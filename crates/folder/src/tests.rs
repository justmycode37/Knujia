mod sealed;

use super::*;
use knujia_core::objects::{Applied, Draft, Kind, MemoryStore, diff_trees};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;

// --- Dying, failing and editing at any step ---

type Hook = Box<dyn FnMut(usize) -> Result<()>>;
thread_local! {
    static HOOK: RefCell<Option<(usize, Hook)>> = const { RefCell::new(None) };
}

pub fn step() -> Result<()> {
    let Some((n, mut hook)) = HOOK.take() else { return Ok(()) };
    let result = hook(n);
    HOOK.set(Some((n + 1, hook)));
    result
}

/// Runs something with a hook. Gives the number of steps, and the result unless it died.
fn hooked<T>(hook: impl FnMut(usize) -> Result<()> + 'static, run: impl FnOnce() -> T) -> (usize, Option<T>) {
    HOOK.set(Some((0, Box::new(hook))));
    let result = catch_unwind(AssertUnwindSafe(run));
    let steps = HOOK.take().map_or(0, |(n, _)| n);
    match result {
        Ok(result) => (steps, Some(result)),
        Err(e) if e.is::<Died>() => (steps, None),
        Err(e) => resume_unwind(e),
    }
}

struct Died;

/// Nothing in this crate cleans up while it unwinds, except for the lock, which the system would
/// do too. So this leaves the same as `kill -9`, and there are thousands of them in a second.
fn die_at(at: usize) -> impl FnMut(usize) -> Result<()> {
    move |n| if n == at { HOOK.set(None); resume_unwind(Box::new(Died)) } else { Ok(()) }
}

// --- A world of random snapshots ---

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ z >> 31) % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// A few seeds each time. `KNUJIA_SEEDS=100-200` tries others.
fn seeds(few: u64) -> std::ops::Range<u64> {
    let Ok(range) = std::env::var("KNUJIA_SEEDS") else { return 0..few };
    let (from, to) = range.split_once('-').unwrap();
    from.parse().unwrap()..to.parse().unwrap()
}

type Files = BTreeMap<String, (Kind, Vec<u8>)>;

fn file(text: &str) -> (Kind, Vec<u8>) {
    (Kind::File, text.into())
}

fn files(list: &[(&str, &str)]) -> Files {
    list.iter().map(|(path, text)| (path.to_string(), file(text))).collect()
}

/// Few names, so files, directories, links and names with other capitals often swap places.
fn random_files(r: &mut Random) -> Files {
    fn fill(r: &mut Random, prefix: &str, depth: usize, out: &mut Files) {
        for names in [["a", "a"], ["b", "B"], ["ä", "a\u{308}"], ["c", "c"]] {
            if r.chance(35) {
                continue;
            }
            let path = format!("{prefix}{}", names[r.below(2)]);
            if depth > 0 && r.chance(45) {
                fill(r, &format!("{path}/"), depth - 1, out);
            } else {
                let content = match r.below(10) {
                    0 | 1 => (Kind::Link, ["b", "../a", "/nowhere"][r.below(3)].into()),
                    n => (if n < 5 { Kind::Executable } else { Kind::File }, ["", "one\n", "two\n", "six\n"][r.below(4)].into()),
                };
                out.insert(path, content);
            }
        }
    }
    let mut out = Files::new();
    fill(r, "", 2, &mut out);
    out
}

struct World {
    dir: TempDir,
    store: MemoryStore,
}

impl World {
    fn new() -> World {
        World { dir: tempfile::tempdir().unwrap(), store: MemoryStore::default() }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn folder(&self) -> Folder {
        Folder::open(self.dir.path(), self.at(".knujia")).unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        fs::write(self.at(path), text).unwrap();
    }

    fn snapshot(&mut self, files: &Files) -> Hash {
        let mut draft = Draft::new(&self.store);
        let edits = files.iter().map(|(path, (kind, data))| (path.clone(), Some(FileRef { kind: *kind, hash: draft.put_blob(data.as_slice()) }))).collect();
        let Applied { tree, collisions } = draft.apply(*objects::EMPTY_TREE, &edits).unwrap();
        assert!(collisions.is_empty(), "{collisions:?}");
        let new = draft.new;
        self.store.keep(new);
        tree
    }

    /// The snapshot a scan leads to, with the contents it can read. This is what the hub would have.
    fn send(&mut self, folder: &mut Locked) -> Hash {
        let edits = folder.scan(None).unwrap().edits;
        let mut draft = Draft::new(&self.store);
        for file in edits.values().flatten() {
            assert_eq!(draft.put_blob(folder.read(file.hash).unwrap()), file.hash);
        }
        let Applied { tree, collisions } = draft.apply(folder.tree(), &edits).unwrap();
        assert!(collisions.is_empty(), "{collisions:?}");
        let new = draft.new;
        self.store.keep(new);
        tree
    }

    /// What the hub would answer to bring a directory from one snapshot to another.
    fn answer(&self, from: Hash, to: Hash) -> (Move, Blobs) {
        let files: BTreeMap<_, _> = diff_trees(&self.store, from, to).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let blobs = files.values().flatten().map(|f| (f.hash, self.store.blob(f.hash).unwrap())).collect();
        (Move { workspace: Some(WorkspaceId(7)), tree: to, on: None, files, left_out: Edits::new() }, blobs)
    }

    fn go(&mut self, files: &Files) -> Put {
        let to = self.snapshot(files);
        let folder = self.folder();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let from = self.send(&mut folder);
        let (to, blobs) = self.answer(from, to);
        put(&mut folder, &to, &blobs).unwrap()
    }

    /// Everything in the directory, with names in the usual form.
    fn on_disk(&self) -> Files {
        read_dir(self.dir.path())
    }

    /// What was saved from being overwritten.
    fn kept(&self) -> Files {
        let kept = self.at(".knujia/kept");
        if kept.exists() { read_dir(&kept) } else { Files::new() }
    }

    /// The snapshot and the edits on top of it are what is on the disk, and nothing else.
    fn check(&mut self) -> Hash {
        let folder = self.folder();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let tree = self.send(&mut folder);
        let known: Files = objects::files(&self.store, tree).unwrap().into_iter()
            .map(|(path, f)| (path.nfc().collect(), (f.kind, self.store.blob(f.hash).unwrap().to_vec()))).collect();
        assert_eq!(show(&known), show(&self.on_disk()));
        folder.tree()
    }
}

fn put(folder: &mut Locked, to: &Move, blobs: &Blobs) -> Result<Put> {
    folder.put(to, &[], &mut |next| Ok([(next[0], blobs[&next[0]].clone())].into()))
}

fn read_dir(root: &Path) -> Files {
    fn below(at: &Path, prefix: &str, out: &mut Files) {
        for entry in fs::read_dir(at).unwrap().map(Result::unwrap) {
            let name: String = entry.file_name().to_str().unwrap().nfc().collect();
            let (path, full) = (format!("{prefix}{name}"), entry.path());
            let kind = entry.file_type().unwrap();
            if name == ".knujia" {
                continue;
            } else if kind.is_dir() {
                below(&full, &format!("{path}/"), out);
            } else if kind.is_symlink() {
                out.insert(path, (Kind::Link, fs::read_link(&full).unwrap().to_str().unwrap().into()));
            } else {
                let kind = if entry.metadata().unwrap().mode() & 0o100 != 0 { Kind::Executable } else { Kind::File };
                out.insert(path, (kind, fs::read(&full).unwrap()));
            }
        }
    }
    let mut out = Files::new();
    below(root, "", &mut out);
    out
}

fn show(files: &Files) -> Vec<String> {
    let mut lines: Vec<String> = files.iter().map(|(path, (kind, data))| format!("{path} {kind:?} {}", String::from_utf8_lossy(data)).nfc().collect()).collect();
    lines.sort();
    lines
}

const DONE: Put = Put::Done { kept: None };

// --- Moving ---

#[test]
fn whoever_comes_first_together_with_others_gets_in() {
    let w = World::new();
    let together = std::sync::Barrier::new(4);
    let come = || {
        let come = |n: usize| {
            together.wait();
            let root = w.at(&n.to_string());
            Folder::open(&root, root.join(".knujia"))?.lock(Duration::from_secs(60)).map(drop)
        };
        (0..50).map(come).filter_map(Result::err).collect::<Vec<_>>()
    };
    std::thread::scope(|s| {
        let all = [(); 4].map(|()| s.spawn(come));
        all.into_iter().for_each(|one| assert_eq!(one.join().unwrap().first().map(ToString::to_string), None));
    });
}

#[test]
fn a_move_ends_at_exactly_the_snapshot() {
    for seed in seeds(3) {
        let (mut r, mut w) = (Random(seed), World::new());
        for step in 0..8 {
            let to = random_files(&mut r);
            assert_eq!(w.go(&to), DONE, "seed {seed} step {step}");
            assert_eq!(show(&w.on_disk()), show(&to), "seed {seed} step {step}");
            assert_eq!(w.check(), w.snapshot(&to), "seed {seed} step {step}");
        }
    }
}

#[test]
fn edits_lead_from_the_snapshot_to_what_is_there() {
    for seed in seeds(12) {
        let (mut r, mut w, mut other) = (Random(seed), World::new(), World::new());
        w.go(&random_files(&mut r));
        let to = random_files(&mut r);
        other.go(&to);
        // The way other programs would do it: without anybody asking us.
        for (from, target) in [(&w, w.at(".knujia/away")), (&other, w.dir.path().to_path_buf())] {
            fs::create_dir_all(&target).unwrap();
            for entry in fs::read_dir(from.dir.path()).unwrap().map(Result::unwrap).filter(|e| e.file_name() != ".knujia") {
                fs::rename(entry.path(), target.join(entry.file_name())).unwrap();
            }
        }
        assert_eq!(show(&w.on_disk()), show(&to));
        w.check();
    }
}

#[test]
fn files_that_are_the_same_are_left_alone() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("b", "2")]));
    let before = fs::metadata(w.at("a")).unwrap();
    w.go(&files(&[("a", "1"), ("b", "3")]));
    let after = fs::metadata(w.at("a")).unwrap();
    assert_eq!((before.ino(), before.ctime_nsec()), (after.ino(), after.ctime_nsec()));
}

// --- Whatever goes wrong ---

/// A directory with edits, and a move that is about to happen.
fn about_to_move(seed: u64) -> (World, Files, Files) {
    let (mut r, mut w) = (Random(seed), World::new());
    w.go(&random_files(&mut r));
    let mut edited = w.on_disk();
    for path in ["a", "c"] {
        if edited.contains_key(path) {
            fs::remove_file(w.at(path)).unwrap();
            w.write(path, "mine\n");
            edited.insert(path.into(), file("mine\n"));
        }
    }
    let mut to = random_files(&mut r);
    if r.chance(50) {
        // Most moves change little.
        let (some, rest) = (to, edited.clone());
        to = rest.into_iter().filter(|(path, _)| !path.starts_with('b') && !path.starts_with('B')).collect();
        to.extend(some.into_iter().filter(|(path, _)| path.starts_with('b') || path.starts_with('B')));
    }
    w.snapshot(&to);
    (w, edited, to)
}

#[test]
fn a_crash_at_any_step_is_repaired() {
    let mut deaths = 0;
    for seed in seeds(2) {
        for at in 0.. {
            let (mut w, before, after) = about_to_move(seed);
            let (_, result) = hooked(die_at(at), || w.go(&after));
            if result.is_some() {
                break;
            }
            deaths += 1;
            // The repair may be cut off too, more than once.
            for again in 0..3 {
                hooked(die_at((at + again) % 5), || w.folder().lock(Duration::ZERO).map(drop).unwrap());
            }
            let tree = w.check();
            let is = show(&w.on_disk());
            if tree == w.snapshot(&after) {
                assert_eq!(is, show(&after), "seed {seed} step {at}");
            } else {
                assert_eq!(is, show(&before), "seed {seed} step {at}");
            }
            assert!(w.kept().is_empty(), "seed {seed} step {at}: {:?}", w.kept());
            assert_eq!(w.go(&after), DONE, "seed {seed} step {at}");
            assert_eq!(show(&w.on_disk()), show(&after), "seed {seed} step {at}");
            assert_eq!(w.check(), w.snapshot(&after), "seed {seed} step {at}");
        }
    }
    assert!(deaths > 20, "{deaths}");
}

#[test]
fn a_failing_disk_loses_nothing() {
    for seed in seeds(2) {
        for at in 0.. {
            let (mut w, _, after) = about_to_move(seed);
            let to = w.snapshot(&after);
            // From this step on nothing works, or only this one doesn't.
            for forever in [true, false] {
                let (steps, _) = hooked(move |n| if n == at || forever && n > at { Err(Errno::NOSPC.into()) } else { Ok(()) }, || {
                    let folder = w.folder();
                    let Ok(mut folder) = folder.lock(Duration::ZERO) else { return };
                    let from = w.send(&mut folder);
                    let (to, blobs) = w.answer(from, to);
                    if let Err(e) = put(&mut folder, &to, &blobs) {
                        assert!(e.is("disk"), "{e:?}");
                    }
                });
                w.check();
                if steps < at {
                    break;
                }
            }
            w.go(&after);
            assert_eq!(show(&w.on_disk()), show(&after), "seed {seed} step {at}");
            assert!(w.kept().is_empty());
            if at > 40 {
                break;
            }
        }
    }
}

/// Somebody writes a file at any moment of a move, and right after it the power goes out or not.
/// What they wrote is there afterwards, in its place or among what was kept.
#[test]
fn an_edit_at_any_moment_of_a_move_stays() {
    let mut met = 0;
    // In 15 the edit is taken away by a move that dies, and a second one follows.
    for seed in seeds(2).chain([15]) {
        for at in 0..60 {
            let mut r = Random(seed * 1000 + at as u64);
            let (mut w, before, after) = about_to_move(seed);
            let paths: Vec<&String> = before.keys().chain(after.keys()).collect();
            let path = paths[r.below(paths.len())].clone();
            let full = w.at(&path);
            let by_rename = r.chance(50);
            let dies = r.chance(50).then(|| at + 1 + r.below(3));
            let written = std::rc::Rc::new(std::cell::Cell::new(false));
            let wrote = written.clone();
            let mut die = dies.map(die_at);
            let hook = move |n| {
                // Same size as "mine\n", as an editor would do it: in place or with a new file.
                if n == at && fs::symlink_metadata(&full).is_ok_and(|m| m.is_file()) {
                    let target = if by_rename { full.with_extension("tmp") } else { full.clone() };
                    fs::write(&target, "EDIT\n").unwrap();
                    fs::rename(&target, &full).unwrap();
                    wrote.set(true);
                }
                die.as_mut().map_or(Ok(()), |die| die(n))
            };
            let (steps, result) = hooked(hook, || w.go(&after));
            // They go on typing before anybody has cleaned up.
            let again = result.is_none() && r.chance(50) && w.at(&path).symlink_metadata().is_ok_and(|m| m.is_file()) && fs::read(w.at(&path)).unwrap() != b"EDIT\n";
            if again {
                w.write(&path, "LAST\n");
            }
            if result.is_some() && steps <= at {
                break;
            }
            if !written.get() {
                continue;
            }
            met += 1;
            let context = format!("seed {seed} step {at} {path} dies {dies:?}");
            w.check();
            let found = |text: &str| [w.on_disk(), w.kept()].iter().any(|files| files.values().any(|(_, data)| data == text.as_bytes()));
            assert!(found("EDIT\n"), "{context}: {:?}", show(&w.on_disk()));
            assert!(!again || found("LAST\n"), "{context}: {:?}", show(&w.on_disk()));
        }
    }
    assert!(met > 10, "{met}");
}

#[test]
fn a_damaged_index_only_means_more_edits() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("d/b", "2")]));
    w.go(&files(&[("a", "3"), ("d/b", "2"), ("c", "4")]));
    let index = fs::read(w.at(".knujia/index")).unwrap();
    for at in (0..index.len()).step_by(29) {
        fs::write(w.at(".knujia/index"), &index[..at]).unwrap();
        w.check();
        let mut broken = index.clone();
        broken[at] ^= 0x55;
        fs::write(w.at(".knujia/index"), &broken).unwrap();
        w.check();
        w.go(&files(&[("a", "5")]));
        assert_eq!(show(&w.on_disk()), ["a File 5"]);
        for (path, text) in [("a", "3"), ("d/b", "2"), ("c", "4")] {
            w.write(path, text);
        }
    }
}

#[test]
fn a_file_of_ours_is_read_as_a_whole_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let own = crate::Own::open(dir.path(), "".as_ref()).unwrap();
    own.write("list", &vec![7; (1 << 20) + 1]).unwrap();
    assert_eq!(own.read("list").unwrap().len(), (1 << 20) + 1);
    // It takes no room on the disk.
    std::fs::File::create(dir.path().join("list")).unwrap().set_len(own::MOST + 1).unwrap();
    assert!(own.read("list").is_err());
}

/// What an agent writes for its own directory is read by the hub, which can do more than the agent.
#[test]
fn an_index_that_we_would_never_write_is_a_damaged_one() {
    let mut w = World::new();
    w.go(&files(&[("p/a", "1")]));
    let hash = objects::FileRef { kind: Kind::File, hash: Hash::of(b"theirs") };
    let step = |path: &str| Step { path: path.into(), after: Some(hash) };
    let entry = |name: &str| Dir { files: [(name.into(), Entry { base: Some(hash), now: None })].into(), ..Dir::default() };
    let intent = |path: &str| Some(index::Intent { place: Place::default(), steps: vec![step(path)], left_out: vec![step(path)] });
    let record = |intent: Option<index::Intent>, files: &Dir| index::encode(Place::default(), intent.as_ref(), files).unwrap();
    // Directories in each other, as many as fit into two megabytes.
    let mut deep = record(None, &Dir::default());
    deep.truncate(deep.len() - 4);
    for _ in 0..200_000 {
        deep.extend_from_slice(&[1, 0, 0, 0, 1, 0, b'a', 0, 0, 0, 0]);
    }
    deep.extend_from_slice(&[0; 4]);
    let mut records = vec![index::seal(deep).unwrap()];
    for path in ["../outside/new", "..", "a/../../outside/new", "/outside", "", ".", ".knujia/x", "a//b", &"x/".repeat(101)] {
        records.push(record(intent(path), &Dir::default()));
        records.push(record(None, &entry(path)));
        records.push(record(None, &Dir { dirs: [(path.into(), entry("new"))].into(), ..Dir::default() }));
    }
    records.push(record(None, &entry("a/b")));
    w.write("outside/letter", "dear");
    for (i, record) in records.iter().enumerate() {
        let folder = Folder::open(w.at("p"), w.at("p/.knujia/desk")).unwrap();
        w.write("p/.knujia/desk/moving/outside/new", "theirs");
        w.write("p/.knujia/desk/moving/new/new", "theirs");
        fs::write(w.at("p/.knujia/desk/index"), record).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        assert!(locked.index.files().is_empty() && locked.index.intent.is_none(), "{i}");
        assert_eq!(locked.scan(None).unwrap().edits.into_keys().collect::<Vec<_>>(), ["a"], "{i}");
        assert_eq!(fs::read_dir(w.at("outside")).unwrap().count(), 1, "{i}");
    }
}

/// It may say so, or look at everything again. It may not end, or take long.
#[test]
fn whatever_lies_where_we_keep_things_a_folder_goes_on() {
    for seed in seeds(3) {
        let (mut r, mut w) = (Random(seed), World::new());
        let (from, to) = (random_files(&mut r), random_files(&mut r));
        w.go(&from);
        let tree = w.snapshot(&to);
        w.write("own", "edit");
        // One index with a move that was cut off, and one without.
        let folder = w.folder();
        let plain = fs::read(w.at(".knujia/index")).unwrap();
        hooked(die_at(20), || w.folder().lock(Duration::ZERO).unwrap().fill(&w.store, tree));
        let indexes = [plain, fs::read(w.at(".knujia/index")).unwrap()];
        for round in 0..80 {
            let mut index = indexes[r.below(2)].clone();
            for _ in 0..1 + r.below(4) {
                let at = r.below(index.len());
                match r.below(5) {
                    0 => index.truncate(at.max(1)),
                    1 => index[at] ^= 1 << r.below(8),
                    2 => index[at..].iter_mut().take(8).for_each(|byte| *byte = 0xff),
                    3 => index.splice(at..at, [0, 0, 0, 0, 1, 0, 0, 0, 1, 0, b'a'].repeat(1 + r.below(300))).for_each(drop),
                    _ => index.splice(at..at, *b"../").for_each(drop),
                }
            }
            // With the right sum it is read to its end.
            if r.chance(70) && index.len() > 12 {
                index = index::seal(index).unwrap();
            }
            _ = fs::remove_file(w.at(".knujia/index"));
            fs::write(w.at(".knujia/index"), &index).unwrap();
            // An edit that no index knows of.
            let edit = format!("edit {round}");
            w.write("own", &edit);
            let start = Instant::now();
            for folder in [&folder, &w.folder()] {
                if let Ok(mut locked) = folder.lock(Duration::ZERO) {
                    _ = locked.scan(None);
                }
            }
            assert!(start.elapsed() < Duration::from_secs(20), "seed {seed} round {round}");
            assert_eq!(w.on_disk().get("own"), Some(&file(&edit)), "seed {seed} round {round}");
        }
    }
}

/// Directories in each other. The deeper one is, the longer it takes to make it, so they are made in
/// parts.
fn deep(at: &Path, depth: usize) {
    let part = |i: usize| at.join(format!("part{i}"));
    let inside = vec!["d"; 19].join("/");
    (0..depth / 20).for_each(|i| fs::create_dir_all(part(i).join(&inside)).unwrap());
    (1..depth / 20).rev().for_each(|i| fs::rename(part(i), part(i - 1).join(&inside).join("d")).unwrap());
}

#[test]
fn directories_can_go_however_deep_they_are() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    deep(&w.at(".knujia/moving/new/x"), 200);
    fs::set_permissions(w.at(".knujia/moving/new/x"), fs::Permissions::from_mode(0o000)).unwrap();
    // Somebody has made them where a file is about to come.
    deep(&w.at("c"), 200);
    w.go(&files(&[("a", "2"), ("c", "3")]));
    assert_eq!(show(&w.on_disk()), ["a File 2", "c File 3"]);
    // One call inside of the other for each of them would need more than this stack.
    deep(&w.at(".knujia/moving/x"), 600);
    let state = w.at(".knujia");
    std::thread::Builder::new().stack_size(256 << 10).spawn(move || remove_all(&state)).unwrap().join().unwrap();
    assert!(!w.at(".knujia").exists());
}

/// Also if it can't even be looked at. What a link leads to stays as it is.
#[cfg(target_os = "macos")]
#[test]
fn what_is_locked_can_go() {
    let w = World::new();
    w.write("mine", "1");
    let locks = "chflags uchg mine; mkdir -p x/d/e; cd x; echo 1 > f; echo 1 > d/e/f; ln -s ../mine link; chflags -h uchg link; \
        chmod +a 'everyone deny delete,writesecurity' f; chflags uchg f; chmod +a 'everyone deny delete,readattr,writeattr,writesecurity' d/e/f; \
        chmod +a 'everyone deny delete,delete_child,list,search,readattr,writesecurity' d/e; chmod +a 'everyone deny delete_child' d .; chflags uchg d .";
    let locked = std::process::Command::new("sh").args(["-c", locks]).current_dir(w.at("")).output().unwrap();
    assert!(locked.stderr.is_empty(), "{locked:?}");
    remove_all(&w.at("x"));
    assert!(fs::symlink_metadata(w.at("x")).is_err());
    assert!(fs::write(w.at("mine"), "2").is_err());
    remove_all(&w.at("mine"));
}

#[test]
fn a_path_that_leads_nowhere_only_means_that_everything_is_looked_at() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    let folder = w.folder();
    folder.watch();
    folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
    for path in ["a/".repeat(200_000) + "x", "../x".into(), String::new()] {
        w.write("a", &format!("{}", path.len()));
        let scan = folder.lock(Duration::ZERO).unwrap().scan(Some(&[path])).unwrap();
        assert_eq!(scan.edits.into_keys().collect::<Vec<_>>(), ["a"]);
    }
    // This is what everything else goes through.
    let mut dirty = Dirty::default();
    dirty.add(&("a/".repeat(200_000) + "x"), true);
    let locked = folder.lock(Duration::ZERO).unwrap();
    for path in ["../x", "..", "a/../../x", "./a"] {
        assert!(disk::Way::new(locked.root.as_fd()).to(path).unwrap().is_none(), "{path}");
    }
}

/// The only test with a real process that is really killed.
#[test]
fn the_lock_dies_with_its_process() {
    const DIR: &str = "KNUJIA_TEST_HOLD_LOCK";
    if let Some(dir) = std::env::var_os(DIR) {
        let dir = PathBuf::from(dir);
        let folder = Folder::open(&dir, dir.join(".knujia")).unwrap();
        let _locked = folder.lock(Duration::ZERO).unwrap();
        fs::write(dir.join("held"), "").unwrap();
        std::thread::sleep(Duration::from_secs(300));
        return;
    }
    let w = World::new();
    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe).args(["--exact", "tests::the_lock_dies_with_its_process"]).env(DIR, w.dir.path())
        .stdout(std::process::Stdio::null()).spawn().unwrap();
    while !w.at("held").exists() {
        assert!(child.try_wait().unwrap().is_none(), "it ended without a lock");
        std::thread::sleep(Duration::from_millis(1));
    }
    let folder = w.folder();
    assert!(folder.lock(Duration::from_millis(5)).err().unwrap().is("busy"));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(folder.lock(Duration::ZERO).is_ok());
}

#[test]
fn only_one_at_a_time() {
    let w = World::new();
    let (a, b) = (w.folder(), w.folder());
    let held = a.lock(Duration::ZERO).unwrap();
    assert!(a.lock(Duration::ZERO).is_err() && b.lock(Duration::from_millis(3)).is_err());
    std::thread::scope(|s| {
        let waits = s.spawn(|| b.lock(Duration::from_secs(300)).map(drop));
        std::thread::sleep(Duration::from_millis(3));
        drop(held);
        waits.join().unwrap().unwrap();
    });
}

#[test]
fn many_can_open_a_new_directory_at_once() {
    for _ in 0..20 {
        let dir = TempDir::new().unwrap();
        let ready = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    ready.wait();
                    let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
                    drop(folder.lock(Duration::from_secs(60)).unwrap());
                });
            }
        });
    }
}

#[test]
fn processes_see_what_others_did() {
    let mut w = World::new();
    let (a, b) = (w.folder(), w.folder());
    for (i, folder) in [&a, &b, &b, &a, &b].into_iter().enumerate() {
        let to = w.snapshot(&files(&[("a", &i.to_string())]));
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let from = w.send(&mut folder);
        let (to, blobs) = w.answer(from, to);
        assert_eq!(put(&mut folder, &to, &blobs).unwrap(), DONE);
        assert_eq!(folder.workspace(), Some(WorkspaceId(7)));
        assert!(folder.scan(None).unwrap().edits.is_empty());
    }
}

#[test]
fn the_hub_can_tell_requests_apart() {
    let mut w = World::new();
    let desk = |w: &World| {
        let folder = w.folder();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        folder.scan(None).unwrap();
        let desk = folder.desk(Edits::new()).unwrap();
        (desk.stamp, desk.turn)
    };
    let first = desk(&w);
    assert!(first.0 != 0 && first == desk(&w));
    w.write("a", "1");
    let edited = desk(&w);
    assert!(edited.0 == first.0 && edited.1 > first.1);
    w.go(&files(&[("a", "2")]));
    assert!(desk(&w).0 != first.0);
}

/// Everything that lies in the directory or was kept, but not what waits for being cleaned up.
fn all_there(w: &World) -> Vec<String> {
    fn below(at: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(at).into_iter().flatten().map(Result::unwrap) {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() && entry.file_name() != "moving" {
                below(&entry.path(), out);
            } else if kind.is_file() {
                out.push(String::from_utf8_lossy(&fs::read(entry.path()).unwrap()).into());
            } else if kind.is_symlink() {
                out.push(fs::read_link(entry.path()).unwrap().to_str().unwrap().into());
            } else if !kind.is_dir() {
                out.push("no file".into());
            }
        }
    }
    let mut out = vec![];
    below(w.dir.path(), &mut out);
    out
}

/// The moves that a file can be part of: it gets other contents, goes, comes, or becomes a directory.
const MOVES: [(&[(&str, &str)], &[(&str, &str)]); 4] =
    [(&[("a", "old!"), ("b", "b")], &[("a", "hub!"), ("b", "c")]), (&[("a", "old!"), ("b", "b")], &[("b", "c")]), (&[("b", "b")], &[("a", "hub!"), ("b", "c")]), (&[("a", "old!")], &[("a/b", "hub!")])];

#[test]
fn an_edit_that_looks_like_nothing_is_found_at_any_moment() {
    for (before, after) in MOVES {
        for at in 0.. {
            let mut w = World::new();
            w.go(&files(before));
            let path = w.at("a");
            let edited = std::rc::Rc::new(std::cell::Cell::new(false));
            let edits = edited.clone();
            let hook = move |n| {
                if n == at && let Ok(meta) = fs::symlink_metadata(&path) && meta.is_file() {
                    // As long as before, in the same file, and with its time set back.
                    fs::write(&path, "mine").unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(meta.modified().unwrap()).unwrap();
                    edits.set(true);
                }
                Ok(())
            };
            let (steps, _) = hooked(hook, || w.go(&files(after)));
            if steps <= at {
                break;
            }
            assert!(!edited.get() || all_there(&w).contains(&"mine".to_string()), "{after:?} step {at}");
            // Whoever looks next finds it.
            w.check();
        }
    }
}

#[test]
fn whatever_takes_the_place_of_a_file_is_not_thrown_away() {
    let kinds: [(&str, fn(&Path)); 4] = [
        ("mine", |path| fs::write(path, "mine").unwrap()),
        ("mine", |path| { fs::create_dir(path).unwrap(); fs::write(path.join("work"), "mine").unwrap() }),
        ("mine", |path| symlink("mine", path).unwrap()),
        ("no file", |path| _ = std::os::unix::net::UnixListener::bind(path).unwrap()),
    ];
    for ((before, after), (kind, (text, make))) in MOVES.into_iter().flat_map(|m| kinds.into_iter().enumerate().map(move |k| (m, k))) {
        for at in 0.. {
            let mut last = 0;
            // It lives, or dies some steps later, and then somebody writes one more file.
            // All of these at every step would take seconds.
            let ends = [(None, false), (Some(1), false), (Some(1), true), (Some(0), false), (Some(2), false), (Some(2), true)];
            for (dies, again) in ends.into_iter().skip((at + kind) % 3).step_by(3) {
                let mut w = World::new();
                w.go(&files(before));
                let path = w.at("a");
                let made = std::rc::Rc::new(std::cell::Cell::new(false));
                let makes = made.clone();
                let hook = move |n| {
                    if n == at {
                        // A name for a socket has to be short, and it is one all the same after it moved.
                        let new = std::env::temp_dir().join(format!("kn{}", Random(at as u64 + 100 * kind as u64 + std::process::id() as u64 * 1000).below(1 << 40)));
                        make(&new);
                        _ = if path.symlink_metadata().is_ok_and(|m| m.is_dir()) { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
                        fs::rename(&new, &path).unwrap();
                        makes.set(true);
                    }
                    if dies.is_some_and(|more| n == at + more) { resume_unwind(Box::new(Died)) }
                    Ok(())
                };
                let (steps, result) = hooked(hook, || w.go(&files(after)));
                last = last.max(steps);
                let again = again && result.is_none() && w.at("a").symlink_metadata().is_err();
                if again {
                    w.write("a", "last");
                }
                drop(w.folder().lock(Duration::ZERO).unwrap());
                let there = all_there(&w);
                assert!(!made.get() || there.contains(&text.to_string()), "{after:?} kind {kind} step {at} dies {dies:?}: {there:?}");
                assert!(!again || there.contains(&"last".to_string()), "{after:?} kind {kind} step {at} dies {dies:?}: {there:?}");
                // And the next one goes on.
                w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
            }
            if last <= at {
                break;
            }
        }
    }
}

// --- Finding edits ---

/// The edits as text: "a f", or "a -" if it is gone.
fn edits(w: &World) -> Vec<String> {
    let edits = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap().edits;
    edits.iter().map(|(path, file)| format!("{path} {}", file.map_or("-".into(), |f| f.kind.to_string()))).collect()
}

#[test]
fn an_edit_cannot_hide() {
    let mut w = World::new();
    w.go(&files(&[("a", "aaa"), ("b", "bbb")]));
    assert!(edits(&w).is_empty());
    // The same size, and with its time set back. Then only the clock of the file system tells, and
    // on Linux that ticks every four milliseconds.
    std::thread::sleep(Duration::from_millis(10));
    let time = fs::metadata(w.at("a")).unwrap().modified().unwrap();
    w.write("a", "AAA");
    fs::File::options().write(true).open(w.at("a")).unwrap().set_modified(time).unwrap();
    assert_eq!(edits(&w), ["a f"]);
    fs::set_permissions(w.at("b"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(edits(&w), ["a f", "b x"]);
}

#[test]
fn an_edit_right_after_a_scan_is_found() {
    let mut w = World::new();
    w.go(&files(&[("a", "0000")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    for i in 0..300 {
        let text = format!("{i:04}");
        fs::write(w.at("a"), &text).unwrap();
        let hash = Hash::of(text.as_bytes());
        assert_eq!(folder.scan(None).unwrap().edits.get("a").copied().flatten().map_or(Hash::of(b"0000"), |f| f.hash), hash);
    }
}

#[test]
fn no_file_is_older_than_its_writing() {
    let w = World::new();
    for _ in 0..300 {
        let before = crate::disk::now();
        w.write("a", "x");
        let stat = fs::metadata(w.at("a")).unwrap();
        assert!(stat.ctime() * 1_000_000_000 + stat.ctime_nsec() >= before, "a scan would take the next edit for this one");
    }
}

#[test]
fn other_capitals_are_a_new_name() {
    let mut w = World::new();
    w.go(&files(&[("README", "x"), ("Src/a", "x"), ("Src/b", "y")]));
    fs::rename(w.at("README"), w.at("readme")).unwrap();
    fs::rename(w.at("Src"), w.at("src")).unwrap();
    assert_eq!(edits(&w), ["README -", "Src/a -", "Src/b -", "readme f", "src/a f", "src/b f"]);
    w.go(&files(&[("Readme", "x"), ("SRC/a", "x"), ("SRC/b", "z")]));
    let mut names: Vec<_> = fs::read_dir(w.dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, [".knujia", "Readme", "SRC"]);
    assert!(edits(&w).is_empty());
}

#[test]
fn a_directory_with_ignored_files_can_get_other_capitals() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", "*.log"), ("Src/a", "x")]));
    w.write("Src/x.log", "log");
    w.go(&files(&[(".gitignore", "*.log"), ("src/a", "x")]));
    assert!(edits(&w).is_empty(), "{:?}", edits(&w));
}

/// Where both can exist, which one is met first is up to the disk, so there are several of them.
#[test]
#[cfg(target_os = "linux")]
fn a_directory_with_other_capitals_is_left_alone_where_it_is_another_one() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", "*.log\nsrc\n"), ("a", "x")]));
    w.write("src", "a file that nobody knows");
    ["Src", "sRc", "srC", "SRC"].iter().for_each(|dir| w.write(&format!("{dir}/x.log"), dir));
    w.go(&files(&[(".gitignore", "*.log\nsrc\n"), ("a", "x"), ("src/a", "x")]));
    ["Src", "sRc", "srC", "SRC"].iter().for_each(|dir| assert_eq!(fs::read_to_string(w.at(dir).join("x.log")).unwrap(), *dir));
    assert_eq!(fs::read_to_string(w.at("src/a")).unwrap(), "x");
}

#[test]
fn ignored_files_are_not_seen_unless_they_are_known() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", "dist/\n*.log\n"), ("dist/keep", "1"), ("sub/.gitignore", "!keep.log\n")]));
    for path in ["dist/keep", "dist/other", "x.log", "sub/keep.log", "sub/x.log", "node_modules/a", ".git/config", "sub/.git/config"] {
        w.write(path, "2");
    }
    assert_eq!(edits(&w), ["dist/keep f", "sub/keep.log f"]);
}

#[test]
fn what_a_program_can_make_again_does_not_travel() {
    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# Made by cargo.\n";
    let mut w = World::new();
    w.go(&files(&[("a", "x"), ("cache/known", "1")]));
    for dir in ["target-2", "web/.pytest_cache", "cache"] {
        w.write(&format!("{dir}/CACHEDIR.TAG"), TAG);
        w.write(&format!("{dir}/debug/deps/a.o"), "2");
    }
    w.write("cache/known", "2");
    // The project itself isn't one, and a file with this name alone says nothing.
    w.write("CACHEDIR.TAG", TAG);
    w.write("notes/CACHEDIR.TAG", "What is this?");
    w.write("notes/b", "x");
    assert_eq!(edits(&w), ["CACHEDIR.TAG f", "cache/known f", "notes/CACHEDIR.TAG f", "notes/b f"]);
    // Something that lands there is what the project has, and what was in its way is kept.
    let mut landed = files(&[("a", "x"), ("cache/known", "2"), ("target-2/debug/deps/a.o", "landed")]);
    landed.extend(files(&[("CACHEDIR.TAG", TAG), ("notes/CACHEDIR.TAG", "What is this?"), ("notes/b", "x")]));
    w.go(&landed);
    assert_eq!(fs::read_to_string(w.at("target-2/debug/deps/a.o")).unwrap(), "landed");
    assert!(edits(&w).is_empty(), "{:?}", edits(&w));
}

#[test]
fn links_are_never_followed() {
    let (mut w, outside) = (World::new(), World::new());
    outside.write("a", "private");
    w.go(&files(&[("src/a", "x"), ("b", "x")]));
    fs::remove_dir_all(w.at("src")).unwrap();
    symlink(outside.dir.path(), w.at("src")).unwrap();
    assert_eq!(edits(&w), ["src l", "src/a -"]);
    w.go(&files(&[("src/a", "new"), ("b", "x")]));
    assert_eq!(fs::read(outside.at("a")).unwrap(), b"private");
    assert_eq!(show(&w.on_disk()), ["b File x", "src/a File new"]);
}

#[test]
fn what_cannot_be_read_is_not_deleted() {
    let mut w = World::new();
    w.go(&files(&[("a", "x"), ("d/b", "x"), ("c", "x")]));
    w.write("a", "y");
    let lock = |path: &str, mode| fs::set_permissions(w.at(path), fs::Permissions::from_mode(mode)).unwrap();
    lock("a", 0);
    lock("d", 0);
    let scan = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    lock("d", 0o755);
    lock("a", 0o644);
    assert!(scan.edits.is_empty(), "{scan:?}");
    assert_eq!(scan.left_out.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["a", "d"]);
    assert_eq!(edits(&w), ["a f"]);
}

#[test]
fn what_cannot_be_stored_is_reported() {
    let w = World::new();
    w.write("bad\nname", "x");
    w.write("ok", "x");
    fs::File::create(w.at("huge")).unwrap().set_len(objects::MAX_FILE + 1).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(w.at("pipe")).status().unwrap().success());
    let scan = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert_eq!(scan.edits.into_keys().collect::<Vec<_>>(), ["ok"]);
    assert_eq!(scan.left_out, [("bad\nname".into(), "contains a control character or backslash".into()), ("huge".into(), "is larger than 64 MB".into())]);
}

#[test]
fn directories_that_lie_too_deep_are_reported_once() {
    let w = World::new();
    let deepest = vec!["d"; 101].join("/");
    for path in ["x/y/a", "x/y/b", "a", "x/a"] {
        w.write(&format!("{deepest}/{path}"), "x");
    }
    let scan = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert_eq!(scan.edits.into_keys().collect::<Vec<_>>(), Vec::<String>::new());
    let problem = |path: &str| (format!("{deepest}/{path}"), "lies in more than 100 directories".to_string());
    assert_eq!(scan.left_out, [problem("a"), problem("x")]);
}

/// A check could put a link to the person's documents in the place of its own directory. Filling
/// that would delete them.
#[test]
fn a_link_in_the_place_of_the_directory_changes_nothing_behind_it() {
    let mut w = World::new();
    let tree = w.snapshot(&[("new".to_string(), (Kind::File, b"x".to_vec()))].into());
    for name in ["docs", "docs/.knujia", "slot", "state", "slot/.knujia"] {
        fs::create_dir(w.at(name)).unwrap();
    }
    w.write("docs/letter", "dear");
    for (root, state, link) in [("slot", "state", "slot"), ("slot", "state", "state"), ("slot", "slot/.knujia/desk", "slot/.knujia"), ("slot", "slot/.knujia/desk", "slot")] {
        let folder = Folder::open(w.at(root), w.at(state)).unwrap();
        fs::rename(w.at(link), w.at("away")).unwrap();
        symlink(w.at("docs"), w.at(link)).unwrap();
        for folder in [Ok(folder), Folder::open(w.at(root), w.at(state))].into_iter().flatten() {
            let error = folder.lock(Duration::ZERO).and_then(|mut locked| locked.fill(&w.store, tree)).unwrap_err();
            assert!(error.is("not_a_directory"), "{link}: {error:?}");
        }
        assert_eq!(fs::read_to_string(w.at("docs/letter")).unwrap(), "dear");
        assert!(!w.at("docs/new").exists() && !w.at("docs/lock").exists());
        fs::remove_file(w.at(link)).unwrap();
        fs::rename(w.at("away"), w.at(link)).unwrap();
    }
}

/// The one who works in there can do that at any moment, also after we have looked.
#[test]
fn a_link_that_appears_in_the_middle_leads_nowhere() {
    let ours = [("index", "theirs"), ("lock", "theirs"), ("desk/index", "theirs"), ("moving/new/a", "theirs"), ("desk/moving/new/a", "theirs")];
    for (from, to) in MOVES.iter().chain([&(&[][..], &[("a", "a"), ("b", "b"), ("src/c", "c")][..])]) {
        for link in ["slot/.knujia", "slot/.knujia/desk", "slot/src"] {
            for at in 0.. {
                let mut w = World::new();
                ours.iter().for_each(|(path, text)| w.write(&format!("docs/{path}"), text));
                w.write("project/src/c", "c");
                let open = |w: &World| Folder::open(w.at("slot"), w.at("slot/.knujia/desk")).unwrap().beside(&w.at("project"));
                let go = |w: &mut World, files: &[(&str, &str)]| {
                    let to = w.snapshot(&self::files(files));
                    let folder = open(w);
                    let mut folder = folder.lock(Duration::ZERO)?;
                    let from = w.send(&mut folder);
                    let (to, blobs) = w.answer(from, to);
                    put(&mut folder, &to, &blobs)
                };
                go(&mut w, from).unwrap();
                let before = read_dir(&w.at("docs"));
                let (link, away, docs) = (w.at(link), w.at("away"), w.at("docs"));
                let swap = move |n| {
                    if n == at {
                        _ = fs::rename(&link, &away);
                        symlink(&docs, &link).unwrap();
                    }
                    Ok(())
                };
                let mut w = w;
                let steps = hooked(swap, || _ = go(&mut w, to)).0;
                assert_eq!(show(&read_dir(&w.at("docs"))), show(&before), "step {at}");
                if at >= steps {
                    break;
                }
            }
        }
    }
}

/// Whatever happens to the files, looking only where something happened finds the same.
#[test]
fn a_watched_folder_misses_nothing() {
    // Elsewhere the others are different files, which no snapshot can hold together.
    let names = ["a", "c", "new", "b", "B", "ä", "a\u{308}"];
    // With few names, things come back to where they were. And a person's folder keeps what an agent's doesn't.
    let forms = [(3, false), (3, true), (7, false), (7, true)].into_iter().filter(|(few, _)| *few == 3 || cfg!(target_os = "macos"));
    for (seed, (few, is_persons)) in seeds(1).flat_map(|seed| forms.clone().map(move |form| (seed, form))) {
        let names = &names[..few];
        let (mut r, mut w) = (Random(seed), World::new());
        w.go(&random_files(&mut r));
        let folder = Folder { is_persons, ..w.folder() };
        folder.watch();
        assert_eq!(folder.watch.get().unwrap().is_some(), cfg!(target_os = "macos"));
        let mut log = vec![];
        for step in 0..60 {
            for _ in 0..1 + r.below(3) {
                let path = |r: &mut Random| (0..1 + r.below(3)).map(|_| names[r.below(names.len())]).collect::<Vec<_>>().join("/");
                let (one, other) = (path(&mut r), path(&mut r));
                let (from, to) = (w.at(&one), w.at(&other));
                let what = r.below(8);
                log.push(format!("{what} {one} {other}"));
                match what {
                    0 | 1 => _ = fs::write(&from, ["1", "2", "3"][r.below(3)]),
                    2 => _ = fs::create_dir_all(from.parent().unwrap()).and_then(|()| fs::write(&from, "deep")),
                    3 => _ = fs::remove_file(&from).or_else(|_| fs::remove_dir_all(&from)),
                    4 => _ = fs::rename(&from, &to),
                    5 if from.is_file() => _ = fs::set_permissions(&from, fs::Permissions::from_mode([0o644, 0o755][r.below(2)])),
                    6 => _ = fs::write(from.with_file_name(".gitignore"), ["a\n", "b/\n", "new\n", ""][r.below(4)]),
                    _ => _ = symlink("a", &from),
                }
            }
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            if r.chance(20) {
                // Somebody else moves the directory meanwhile, or it moves itself.
                let to = random_files(&mut r);
                if r.chance(50) {
                    drop(locked);
                    w.go(&to);
                    locked = folder.lock(Duration::ZERO).unwrap();
                } else {
                    let to = w.snapshot(&to);
                    let from = w.send(&mut locked);
                    let (to, blobs) = w.answer(from, to);
                    put(&mut locked, &to, &blobs).unwrap();
                }
            }
            locked.scan(None).unwrap();
            let edits = locked.index.edits().clone();
            assert_eq!(edits, locked.index.files().edits(), "seed {seed} step {step}");
            let private = private::listed(&locked.own).unwrap();
            let mut missed = scan::look(&locked.root, locked.index.files(), &watch::EVERYTHING, &private, false).unwrap().change;
            private.values().filter(|path| locked.index.files().get(path).is_hiding()).for_each(|path| missed.remove(path));
            locked.index.learn(&missed);
            assert_eq!(edits, *locked.index.edits(), "seed {seed} step {step}, {} names, a person's: {is_persons}: {log:#?}", names.len());
        }
    }
}

/// Waits until whoever looks only when there is news knows everything that is there.
fn until_known(folder: &Folder, about: &str) {
    let begun = Instant::now();
    loop {
        // It may come while somebody looks.
        if folder.take_news() {
            folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
        }
        let locked = folder.lock(Duration::ZERO).unwrap();
        let mut missed = vec![];
        let found = scan::look(&locked.root, locked.index.files(), &watch::EVERYTHING, &Default::default(), false).unwrap();
        found.change.walk(&mut |path, entry| if entry.edit() != locked.index.files().get(path).edit() { missed.push(path.to_string()) });
        if missed.is_empty() {
            return;
        }
        assert!(begun.elapsed() < Duration::from_secs(20), "{about}: {missed:#?}");
        drop(locked);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn whoever_waits_for_news_misses_nothing() {
    let names = ["a", "b", "c", "d"];
    for seed in seeds(4) {
        let (mut r, mut w, away) = (Random(seed), World::new(), tempfile::tempdir().unwrap());
        w.go(&random_files(&mut r));
        let folder = w.folder();
        folder.watch();
        let mut log = vec![];
        for _ in 0..8 {
            for _ in 0..1 + r.below(8) {
                let path = |r: &mut Random| (0..1 + r.below(3)).map(|_| names[r.below(names.len())]).collect::<Vec<_>>().join("/");
                let (one, other, outside) = (path(&mut r), path(&mut r), away.path().join(names[r.below(2)]));
                let (from, to, what) = (w.at(&one), w.at(&other), r.below(8));
                log.push(format!("{what} {one} {other}"));
                _ = match what {
                    0 | 1 => fs::write(&from, r.below(1000).to_string()),
                    2 => fs::create_dir_all(&from).and_then(|()| fs::write(from.join("a"), "deep")),
                    3 => fs::remove_file(&from).or_else(|_| fs::remove_dir_all(&from)),
                    4 | 5 => fs::rename(&from, &to),
                    // Whole directories go and come.
                    6 => fs::rename(&from, &outside),
                    _ => fs::rename(&outside, &to),
                };
                std::thread::sleep(Duration::from_micros([0, 0, 50, 2000][r.below(4)]));
            }
            match r.below(4) {
                // A command has looked, and may not have said what it found.
                0 => _ = folder.lock(Duration::ZERO).unwrap().scan(Some(&[])).unwrap(),
                1 => _ = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap(),
                2 => until_known(&folder, &format!("seed {seed}: {log:#?}")),
                _ => {}
            }
        }
        until_known(&folder, &format!("seed {seed}: {log:#?}"));
    }
}

#[test]
#[cfg(target_os = "macos")]
fn news_is_what_others_do_and_not_the_look_itself() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    fs::create_dir_all(w.at(".knujia/agents/ann")).unwrap();
    let folder = Folder::open(w.dir.path(), w.at(".knujia/desk")).unwrap();
    folder.watch();
    let look = || folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
    // What came before it watched may still come, a file that is this new is written down once more when it is older,
    // and on a busy computer a sign comes too late.
    let rests = |meanwhile: &dyn Fn()| (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(25));
        meanwhile();
        look();
        !folder.take_news()
    });
    assert!(folder.take_news(), "nobody has looked yet");
    assert!(rests(&|| ()));
    assert!(rests(&|| w.write(".knujia/agents/ann/a", "1")), "that is for another one to look after");
    for path in ["a", "new", "deep/new", ".knujia/desk/later/1", ".knujia/desk/program"] {
        w.write(path, "2");
        // All that happened before a look has come when it is over.
        look();
        assert!(folder.take_news() && rests(&|| ()), "{path}");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn a_folder_that_is_moved_away_and_made_anew_is_still_watched() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    let (root, away) = (w.at("root"), w.at("away"));
    fs::create_dir(&root).unwrap();
    let folder = Folder::open(&root, root.join(".knujia")).unwrap();
    folder.watch();
    until_known(&folder, "before");
    for n in 0..3 {
        fs::rename(&root, away.with_extension(n.to_string())).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), n.to_string()).unwrap();
        until_known(&folder, "another one is there");
        fs::write(root.join("a"), "later").unwrap();
        until_known(&folder, "an edit in it");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn a_watched_folder_sees_an_edit_under_any_spelling_of_its_path() {
    let mut w = World::new();
    w.go(&files(&[("Src/Ä/a", "1"), ("Src/b", "1")]));
    let folder = w.folder();
    folder.watch();
    let edits = || folder.lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.into_iter().collect::<Vec<_>>();
    assert!(edits().is_empty());
    for (path, n) in ["src/ä/a", "SRC/a\u{308}/A", "Src/Ä/a", "src/A\u{308}/a"].into_iter().zip(2..) {
        w.write(path, &n.to_string());
        let hash = Hash::of(n.to_string().as_bytes());
        assert!(matches!(&edits()[..], [(at, Some(file))] if at == "Src/Ä/a" && file.hash == hash), "{path}");
    }
}

#[test]
fn a_watched_folder_forgets_no_edit_that_a_full_disk_could_not_write_down() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    let folder = w.folder();
    folder.watch();
    let edits = || folder.lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.into_keys().collect::<Vec<_>>();
    assert!(edits().is_empty());
    w.write("a", "2");
    assert_eq!(hooked(|_| Err(Errno::NOSPC.into()), edits).1.unwrap(), ["a"]);
    assert_eq!(edits(), ["a"]);
}

// --- Things in the way ---

#[test]
fn nothing_is_written_over_a_new_edit() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("b", "1"), ("c", "1")]));
    let to = w.snapshot(&files(&[("a", "2"), ("b", "2"), ("new", "2")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let from = w.send(&mut folder);
    let (to, blobs) = w.answer(from, to);
    w.write("b", "mine");
    w.write("c", "mine");
    w.write("new", "mine");
    assert_eq!(put(&mut folder, &to, &blobs).unwrap(), Put::Changed);
    assert_eq!(show(&w.on_disk()), ["a File 1", "b File mine", "c File mine", "new File mine"]);
    assert_eq!(folder.scan(None).unwrap().edits.len(), 3);
}

#[test]
fn what_the_hub_did_not_take_stays_an_edit() {
    let mut w = World::new();
    w.go(&files(&[("a", "1")]));
    w.write("a", "2");
    w.write("new", "2");
    let to = w.snapshot(&files(&[("a", "1"), ("b", "2")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let sent = w.send(&mut folder);
    let (_, blobs) = w.answer(sent, to);
    let file = |text: &str| Some(FileRef { kind: Kind::File, hash: Hash::of(text.as_bytes()) });
    let to = Move { workspace: None, tree: to, on: None, files: [("b".into(), file("2"))].into(), left_out: [("a".into(), file("1")), ("new".into(), None)].into() };
    assert_eq!(put(&mut folder, &to, &blobs).unwrap(), DONE);
    assert_eq!(show(&w.on_disk()), ["a File 2", "b File 2", "new File 2"]);
    assert_eq!(folder.scan(None).unwrap().edits, [("a".into(), file("2")), ("new".into(), file("2"))].into());
}

#[test]
fn what_the_hub_was_not_told_stays_an_edit() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("b", "1"), ("c", "1")]));
    for path in ["a", "b", "new"] {
        w.write(path, "2");
    }
    let tree = w.snapshot(&files(&[("a", "3"), ("b", "1"), ("c", "3"), ("new", "3")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let mut edits = folder.scan(None).unwrap().edits;
    // The hub only knows that c is as it was.
    let (to, blobs) = w.answer(folder.tree(), tree);
    folder.put(&to, &["a".into(), "b".into(), "new".into()], &mut |next| Ok([(next[0], blobs[&next[0]].clone())].into())).unwrap();
    assert_eq!(show(&w.on_disk()), ["a File 2", "b File 2", "c File 3", "new File 2"]);
    assert_eq!(folder.scan(None).unwrap().edits, edits);
    edits.clear();
    drop(folder);
    assert_eq!(w.check(), tree);
}

/// A file that has to wait.
fn eves(path: &str) -> Wait {
    Wait { path: path.into(), file: None, had: None, by: "Eve's".into(), to: None }
}

/// Goes to a snapshot, but what `waits` says needs a yes. `None` if the folder changes meanwhile.
fn go_without(w: &mut World, to: Hash, waits: &dyn Fn(&str) -> bool) -> Option<()> {
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let from = w.send(&mut folder);
    let (mut to, blobs) = w.answer(from, to);
    let holds = to.files.keys().filter(|path| waits(path)).map(|path| (path.clone(), eves(path))).collect();
    folder.hold(&mut to, holds, &[]).unwrap();
    (put(&mut folder, &to, &blobs).unwrap() == DONE).then_some(())
}

fn say_yes(w: &World) -> Put {
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    folder.scan(None).unwrap();
    folder.release(&|_| true, &mut |next| Ok([(next[0], w.store.blob(next[0]).unwrap())].into())).unwrap()
}

#[test]
fn what_waits_for_a_yes_stays_out_and_nobody_takes_that_for_an_edit() {
    let mut w = World::new();
    let waits = |path: &str| path.starts_with(".x/");
    w.go(&files(&[(".x/a", "1"), ("b", "1")]));
    let second = w.snapshot(&files(&[(".x/a", "2"), (".x/new", "2"), ("b", "2")]));
    go_without(&mut w, second, &waits).unwrap();
    assert_eq!(show(&w.on_disk()), [".x/a File 1", "b File 2"]);
    let edits = |w: &World| w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert_eq!(edits(&w), Scan::default());
    // Their own edits go on, and what waits stays what it is.
    w.write("b", "mine");
    assert_eq!(edits(&w).edits.into_keys().collect::<Vec<_>>(), ["b"]);
    // Another version takes its place, and what is gone from the project needs no yes.
    let third = w.snapshot(&files(&[(".x/a", "3"), ("b", "mine")]));
    go_without(&mut w, third, &waits).unwrap();
    assert_eq!((edits(&w), show(&w.on_disk())), (Scan::default(), vec![".x/a File 1".into(), "b File mine".into()]));
    assert_eq!(w.folder().lock(Duration::ZERO).unwrap().waits().keys().collect::<Vec<_>>(), [".x/a"]);
    // An edit of what is there in its place isn't sent, and isn't lost either, whatever the person says.
    w.write(".x/a", "own");
    let said = edits(&w);
    assert!(said.edits.is_empty() && said.left_out[0].0 == ".x/a", "{said:?}");
    say_yes(&w);
    assert_eq!(show(&w.on_disk()), [".x/a File own", "b File mine"]);
    fs::remove_file(w.at(".x/a")).unwrap();
    // Beside the yes, an edit that nobody has sent stays one.
    w.write("c", "new");
    say_yes(&w);
    assert_eq!(show(&w.on_disk()), [".x/a File 3", "b File mine", "c File new"]);
    assert_eq!(edits(&w).edits.into_keys().collect::<Vec<_>>(), ["c"]);
    assert_eq!(w.check(), third);
    assert!(w.folder().lock(Duration::ZERO).unwrap().waits().is_empty());
}

/// Whoever loses the list, or does what the error says, neither loses an edit nor tells of one that nobody has made.
#[test]
fn without_the_list_what_waits_still_does() {
    let waits = |path: &str| path.starts_with(".x/");
    for how in ["gone", "nonsense", "too large", "a directory"] {
        let mut w = World::new();
        w.go(&files(&[(".x/a", "1"), ("b", "1")]));
        let second = w.snapshot(&files(&[(".x/a", "2"), (".x/new", "2"), ("b", "2")]));
        go_without(&mut w, second, &waits).unwrap();
        let list = w.at(".knujia/waits");
        fs::remove_file(&list).unwrap();
        match how {
            "nonsense" => fs::write(&list, "[{").unwrap(),
            "too large" => fs::File::create(&list).unwrap().set_len(own::MOST + 1).unwrap(),
            "a directory" => fs::create_dir(&list).unwrap(),
            _ => {}
        }
        if let Err(e) = w.folder().lock(Duration::ZERO) {
            assert!(e.is("unreadable") && e.next[0].starts_with(&format!("Move it away: mv '{0}' '{0}.old'.", list.display())), "{e:?}");
            fs::rename(&list, w.at(".knujia/waits.old")).unwrap();
        }
        let look = |w: &World| {
            let folder = w.folder();
            let mut folder = folder.lock(Duration::ZERO).unwrap();
            let Scan { edits, left_out } = folder.scan(None).unwrap();
            assert!(edits.is_empty(), "{how}: {edits:?}");
            assert_eq!(folder.waits().keys().collect::<Vec<_>>(), [".x/a", ".x/new"], "{how}");
            left_out.into_iter().map(|(path, _)| path).collect::<Vec<_>>()
        };
        // Nobody knows whether the one that is there was edited, so it isn't written over.
        assert_eq!((look(&w), show(&w.on_disk())), (vec![".x/a".to_string()], vec![".x/a File 1".into(), "b File 2".into()]), "{how}");
        say_yes(&w);
        assert_eq!(show(&w.on_disk()), [".x/a File 1", ".x/new File 2", "b File 2"], "{how}");
        fs::remove_file(w.at(".x/a")).unwrap();
        say_yes(&w);
        assert_eq!(w.check(), second, "{how}");
    }
}

/// Somebody can land as many as they like.
#[test]
fn very_many_can_wait() {
    let mut w = World::new();
    let names: Vec<String> = (0..4000).map(|n| format!(".x/{n}{}", "x".repeat(240))).collect();
    let all = w.snapshot(&files(&names.iter().map(|name| (name.as_str(), "1")).collect::<Vec<_>>()));
    go_without(&mut w, all, &|_| true).unwrap();
    assert!(fs::metadata(w.at(".knujia/waits")).unwrap().len() > 1 << 20);
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    assert_eq!((folder.scan(None).unwrap(), folder.waits().len()), (Scan::default(), 4000));
}

/// Then nothing has changed, and every other command goes on.
#[test]
fn a_list_that_is_too_long_is_never_begun() {
    let mut w = World::new();
    let first = w.snapshot(&files(&[("b", "1")]));
    w.go(&files(&[("b", "1")]));
    let second = w.snapshot(&files(&[(".x/a", "2"), ("b", "2")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let from = w.send(&mut folder);
    let (mut to, _) = w.answer(from, second);
    let long = Wait { by: "x".repeat(own::MOST as usize), ..eves(".x/a") };
    let e = folder.hold(&mut to, [(".x/a".into(), long)].into(), &[]).unwrap_err();
    assert!(e.is("too_many") && e.next[0].contains("undo the change"), "{e:?}");
    assert!(folder.waits().is_empty() && !w.at(".knujia/waits").exists());
    drop(folder);
    assert_eq!(w.check(), first);
}

#[test]
fn whoever_deletes_what_is_in_its_place_hears_that_the_project_still_has_it() {
    let mut w = World::new();
    w.go(&files(&[(".x/a", "1")]));
    let second = w.snapshot(&files(&[(".x/a", "2")]));
    go_without(&mut w, second, &|_| true).unwrap();
    fs::remove_file(w.at(".x/a")).unwrap();
    let said = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert!(said.edits.is_empty() && said.left_out[0].0 == ".x/a" && said.left_out[0].1.contains("was deleted here"), "{said:?}");
    say_yes(&w);
    assert_eq!(w.check(), second);
}

/// A hub that has forgotten everything never had the file as far as it knows. So it is an edit from then on.
#[test]
fn what_waits_is_an_edit_again_for_a_hub_without_it() {
    let mut w = World::new();
    w.go(&files(&[(".x/a", "1"), ("b", "1")]));
    let second = w.snapshot(&files(&[(".x/a", "2"), ("b", "1")]));
    go_without(&mut w, second, &|path| path == ".x/a").unwrap();
    let (folder, all) = (w.folder(), w.snapshot(&files(&[("b", "1")])));
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    folder.start_over(&[]).unwrap();
    assert_eq!(folder.scan(None).unwrap().edits.into_keys().collect::<Vec<_>>(), ["b"]);
    let mut to = Move { tree: all, workspace: None, files: [].into(), left_out: [(".x/a".into(), None)].into(), on: None };
    folder.hold(&mut to, Waits::new(), &[]).unwrap();
    assert_eq!(folder.put(&to, &[], &mut |_| unreachable!()).unwrap(), DONE);
    assert_eq!(folder.scan(None).unwrap().edits.into_keys().collect::<Vec<_>>(), [".x/a"]);
    assert!(folder.waits().is_empty());
}

#[test]
fn two_names_are_one_file_only_where_the_disk_says_so() {
    let w = World::new();
    w.write(".x/a", "1");
    w.write(".x/b", "1");
    let folder = w.folder();
    let folder = folder.lock(Duration::ZERO).unwrap();
    assert_eq!([".X/A", ".x/b", ".x/c"].map(|other| folder.is_one_file(".x/a", other)), [w.at(".X/A").exists(), false, false]);
    assert!(!folder.is_one_file(".x/c", ".x/d"));
}

#[test]
fn links_that_nobody_hears_of_are_known_too() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", ".cursor\n"), ("tools/hooks.json", "1")]));
    std::os::unix::fs::symlink("tools", w.at(".cursor")).unwrap();
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    assert!(folder.scan(None).unwrap().edits.is_empty());
    assert!(folder.reach(&[], &[], &Edits::new()).get("tools/hooks.json").is_some());
}

/// Whatever happens, a file that waits is never there, nobody hears of an edit that nobody has made, and
/// after the yes the folder is what it should be.
#[test]
fn what_waits_is_never_there_before_the_yes_also_after_a_crash() {
    let waits = |path: &str| path.starts_with(['b', 'B']);
    let mut held = 0;
    for seed in seeds(2) {
        for at in 0.. {
            let (mut w, before, after) = about_to_move(seed);
            let mut r = Random(seed);
            let (first, to) = (w.snapshot(&random_files(&mut r)), w.snapshot(&after));
            let allowed = |w: &World, context: &str| {
                for (path, is) in w.on_disk().iter().filter(|(path, _)| waits(path)) {
                    assert!(before.iter().any(|(old, was)| old.to_lowercase() == path.to_lowercase() && was == is), "{context}: {path}");
                }
            };
            let (_, done) = hooked(die_at(at), || {
                go_without(&mut w, first, &waits);
                go_without(&mut w, to, &waits);
            });
            let context = format!("seed {seed} step {at}");
            allowed(&w, &context);
            // Both may have to be done again, as the hub does with the next command.
            go_without(&mut w, to, &waits).unwrap_or_else(|| panic!("{context}"));
            allowed(&w, &context);
            let folder = w.folder();
            let mut folder = folder.lock(Duration::ZERO).unwrap();
            assert_eq!(w.send(&mut folder), to, "{context}");
            held += folder.waits().len();
            drop(folder);
            hooked(die_at(at % 7), || say_yes(&w));
            say_yes(&w);
            assert_eq!(show(&w.on_disk()), show(&after), "{context}");
            assert_eq!(w.check(), to, "{context}");
            if done.is_some() {
                break;
            }
        }
    }
    assert!(held > 20, "{held}");
}

#[test]
fn a_hub_cannot_write_outside() {
    let w = World::new();
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    for path in ["../x", "/x", "a/../../x", ".git/hooks/x", ".knujia/x", "a//b", ""] {
        let to = Move { workspace: None, tree: Hash::of(b""), on: None, files: [(path.into(), None)].into(), left_out: Edits::new() };
        assert!(put(&mut folder, &to, &Blobs::new()).unwrap_err().is("bad_path"), "{path}");
    }
}

#[test]
fn ignored_files_make_room_only_when_they_must() {
    let mut w = World::new();
    let ignore = (".gitignore", "build\n*.log\n");
    w.go(&files(&[ignore, ("src/a", "1")]));
    w.write("build/out", "big");
    w.write("src/x.log", "log");
    assert_eq!(w.go(&files(&[ignore])), DONE);
    assert!(w.at("build/out").exists() && w.at("src/x.log").exists());
    let Put::Done { kept: Some(kept) } = w.go(&files(&[ignore, ("build", "a file"), ("src/x.log/a", "1")])) else { panic!() };
    assert_eq!((fs::read(kept.join("build/out")).unwrap(), fs::read(kept.join("src/x.log")).unwrap()), (b"big".to_vec(), b"log".to_vec()));
    assert!(edits(&w).is_empty());
}

#[test]
fn a_file_too_large_to_store_makes_room_too() {
    let mut w = World::new();
    fs::File::create(w.at("data")).unwrap().set_len(objects::MAX_FILE + 1).unwrap();
    assert!(matches!(w.go(&files(&[("data", "small")])), Put::Done { kept: Some(_) }));
    assert_eq!(show(&w.on_disk()), ["data File small"]);
}

#[test]
fn a_directory_without_rights_says_so() {
    let mut w = World::new();
    w.go(&files(&[("d/a", "1"), ("b", "1")]));
    let to = w.snapshot(&files(&[("d/a", "2"), ("b", "2")]));
    fs::set_permissions(w.at("d"), fs::Permissions::from_mode(0o555)).unwrap();
    let error = {
        let folder = w.folder();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let from = w.send(&mut folder);
        let (to, blobs) = w.answer(from, to);
        put(&mut folder, &to, &blobs).unwrap_err()
    };
    assert!(error.is("disk") && error.message.contains("denied"), "{error:?}");
    w.check();
    fs::set_permissions(w.at("d"), fs::Permissions::from_mode(0o755)).unwrap();
    w.go(&files(&[("d/a", "2"), ("b", "2")]));
    assert_eq!(show(&w.on_disk()), ["b File 2", "d/a File 2"]);
}

// --- For places where nobody works ---

#[test]
fn filling_replaces_what_cannot_be_read() {
    let mut w = World::new();
    let tree = w.snapshot(&files(&[("a", "x"), ("d/e/b", "x")]));
    w.folder().lock(Duration::ZERO).unwrap().fill(&w.store, tree).unwrap();
    w.write("bad\nname", "x");
    w.write("closed/bad\nname", "x");
    std::thread::sleep(Duration::from_millis(10));
    for (path, mode) in [("a", 0), ("d/e", 0), ("d", 0), ("closed", 0o500)] {
        fs::set_permissions(w.at(path), fs::Permissions::from_mode(mode)).unwrap();
    }
    w.folder().lock(Duration::ZERO).unwrap().fill(&w.store, tree).unwrap();
    assert_eq!(show(&w.on_disk()), ["a File x", "d/e/b File x"]);
}

#[test]
fn filling_throws_edits_away_and_keeps_what_is_ignored() {
    for seed in seeds(6) {
        let (mut r, mut w) = (Random(seed), World::new());
        for step in 0..5 {
            let mut to = random_files(&mut r);
            to.insert(".gitignore".into(), file("cache/\n"));
            let tree = w.snapshot(&to);
            // Half of the time from a store that doesn't know the snapshot before.
            let mut other = World::new();
            other.snapshot(&to);
            let store = if r.chance(50) { &w.store } else { &other.store };
            w.folder().lock(Duration::ZERO).unwrap().fill(store, tree).unwrap();
            let mut there = w.on_disk();
            assert_eq!(there.remove("cache/x").is_some(), step > 0);
            assert_eq!(show(&there), show(&to), "seed {seed} step {step}");
            w.write("cache/x", "warm");
            w.write("left/behind", "by a check");
            for path in to.keys().filter(|path| *path != ".gitignore").take(2) {
                _ = fs::remove_file(w.at(path));
            }
        }
    }
}

#[test]
fn starting_over_makes_every_file_an_edit() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("d/b", "2")]));
    w.folder().lock(Duration::ZERO).unwrap().start_over(&[]).unwrap();
    assert_eq!(edits(&w), ["a f", "d/b f"]);
    assert_eq!(w.check(), *objects::EMPTY_TREE);
    assert_eq!(w.folder().lock(Duration::ZERO).unwrap().workspace(), Some(WorkspaceId(7)), "it is still for the same work");
}

/// The hub knows the snapshot no more, and gets everything as an edit. What can't be one wasn't deleted by anybody.
#[test]
fn whoever_starts_over_says_what_they_cannot_offer() {
    use std::os::unix::fs::PermissionsExt;
    let mut w = World::new();
    let old = files(&[(".x/a", "1"), ("b", "1"), ("dark", "1"), ("gone", "1"), ("large", "1"), ("shut/in/c", "1")]);
    w.go(&old);
    let second = w.snapshot(&files(&[(".x/a", "2"), ("b", "1"), ("dark", "1"), ("gone", "1"), ("large", "1"), ("shut/in/c", "1")]));
    go_without(&mut w, second, &|path| path == ".x/a").unwrap();
    let root = w.dir.path().to_path_buf();
    let may = |path: &str, mode| fs::set_permissions(root.join(path), fs::Permissions::from_mode(mode)).unwrap();
    ["dark", "shut"].into_iter().for_each(|path| may(path, 0));
    w.write("large", "the hub doesn't take this");
    fs::remove_file(w.at("gone")).unwrap();
    let (folder, untold) = (w.folder(), ["large".to_string()]);
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    folder.scan(None).unwrap();
    folder.start_over(&untold).unwrap();
    for _ in 0..2 {
        let mut edits = folder.scan(None).unwrap().edits;
        edits.remove("large").unwrap();
        let desk = folder.desk(edits).unwrap();
        assert_eq!(desk.edits.into_keys().collect::<Vec<_>>(), ["b"]);
        let was = |path: &str| (path.to_string(), objects::find(&w.store, second, path).unwrap().unwrap());
        assert_eq!(desk.not_offered, [".x/a", "dark", "large", "shut/in/c"].map(was).into());
    }
    // The hub has all of it as it is here, so it has nothing to say about that.
    let now = w.snapshot(&files(&[(".x/a", "2"), ("b", "1"), ("dark", "1"), ("large", "1"), ("shut/in/c", "1")]));
    let (to, _) = w.answer(now, now);
    folder.put(&to, &untold, &mut |_| unreachable!()).unwrap();
    may("dark", 0o644);
    may("shut", 0o755);
    assert_eq!(folder.scan(None).unwrap().edits.into_keys().collect::<Vec<_>>(), ["large"]);
    assert_eq!(folder.waits().keys().collect::<Vec<_>>(), [".x/a"]);
}

#[test]
fn a_new_directory_gets_what_was_installed() {
    let (mut main, mut new) = (World::new(), World::new());
    let all = files(&[(".gitignore", "/target\n.venv\n"), ("web/.gitignore", "dist/\n"), ("web/a", "1")]);
    main.go(&all);
    for path in ["node_modules/x/index.js", "web/node_modules/y", "web/dist/z", "target/debug/app", ".venv/pyvenv.cfg", "edited", "gone/node_modules/x"] {
        main.write(path, "main");
    }
    symlink("x/index.js", main.at("node_modules/link")).unwrap();
    new.go(&all);
    new.write("web/dist/z", "mine");
    new.folder().beside(main.dir.path()).bring().unwrap();
    let is = show(&new.on_disk());
    assert_eq!(is, [".gitignore File /target\n.venv\n", "node_modules/link Link x/index.js", "node_modules/x/index.js File main", "target/debug/app File main", "web/.gitignore File dist/\n", "web/a File 1", "web/dist/z File mine", "web/node_modules/y File main"]);
    assert!(edits(&new).is_empty());
    let time = |w: &World| fs::metadata(w.at("target/debug/app")).unwrap().modified().unwrap();
    assert_eq!(time(&main), time(&new));
    // A copy, not the same file.
    new.write("target/debug/app", "new");
    assert_eq!(fs::read(main.at("target/debug/app")).unwrap(), b"main");
}

/// What a person's folder says and does when somebody else's `.gitignore` lands.
#[test]
fn what_was_ignored_stays_here_whatever_lands() {
    let rules = ".env\nsecrets.json\n/build\n*.tmp\n!b.tmp\n";
    let mut w = World::new();
    let mut all = files(&[("a", "1"), (".gitignore", rules), ("web/.gitignore", "own\n"), ("web/a", "1")]);
    w.go(&all);
    for path in [".env", "secrets.json", "web/secrets.json", "web/own", "build/x/y", "web/build", "a.tmp", "b.tmp"] {
        w.write(path, "mine");
    }
    assert_eq!(edits(&w), ["b.tmp f", "web/build f"]);
    let folder = w.folder();
    folder.watch();
    folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
    // One file loses its lines and says more, the other one goes.
    all.insert(".gitignore".into(), file("!.env\n"));
    all.remove("web/.gitignore");
    let look = |folder: &Folder| {
        let scan = folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
        (scan.edits.into_keys().collect::<Vec<_>>(), scan.left_out.into_iter().map(|(path, _)| path).collect::<Vec<_>>())
    };
    let hidden = [".env", "a.tmp", "build", "secrets.json", "web/own", "web/secrets.json"];
    all.extend(files(&[("b.tmp", "mine"), ("web/build", "mine")]));
    assert_eq!(w.go(&all), DONE);
    // It says so each time, and to a new process as well.
    for folder in [&folder, &folder, &w.folder()] {
        assert_eq!(look(folder), (vec![], hidden.map(String::from).to_vec()));
    }
    // Something lands in their place. What was there is kept, as for everything that is ignored.
    all.extend(files(&[("secrets.json", "theirs"), ("build", "theirs")]));
    assert!(matches!(w.go(&all), Put::Done { kept: Some(_) }));
    assert!(w.kept().values().filter(|(_, data)| data == b"mine").count() == 2, "{:?}", w.kept());
    // Only who works here says otherwise, but not of a secret.
    let list = fs::read_to_string(w.at(".knujia/private")).unwrap();
    fs::write(w.at(".knujia/private"), list.replace("web/own", "").replace(".env", "")).unwrap();
    assert_eq!(look(&w.folder()), (vec!["web/own".into()], [".env", "a.tmp", "web/secrets.json"].map(String::from).to_vec()));
    // Their own change of the file counts too.
    w.write(".gitignore", "!.env\n/new\n");
    w.write("new", "1");
    assert_eq!(look(&w.folder()).0, [".gitignore", "web/own"]);
    w.write(".gitignore", "!.env\n");
    assert_eq!(look(&w.folder()).0, ["new", "web/own"]);
}

#[test]
fn a_secret_is_known_by_its_name_or_by_the_key_in_it() {
    let w = World::new();
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nx\n";
    w.write(".gitignore", "!*\n");
    for (path, text) in [("d/.env", ""), (".ENV.local", ""), ("id_ed25519", key), ("a.key", key), ("d/b.PEM", key), ("c.p12", ""), (".env.key", "token"), ("signing.p8", key), ("deploy", key), ("two.pem", &format!("Name: x\n{key}"))] {
        w.write(path, text);
    }
    for path in [".env.example", ".environment", "ca.pem", "talk.key", "id_rsa.pub", "env"] {
        w.write(path, "public");
    }
    w.write("keys.rs", &format!("const KEY: &str = \"{key}\";"));
    let scan = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert_eq!(scan.edits.into_keys().collect::<Vec<_>>(), [".env.example", ".environment", ".gitignore", "ca.pem", "env", "id_rsa.pub", "keys.rs", "talk.key"]);
    assert_eq!(scan.left_out.into_iter().map(|(path, _)| path).collect::<Vec<_>>(), [".ENV.local", ".env.key", "a.key", "c.p12", "d/.env", "d/b.PEM", "deploy", "id_ed25519", "signing.p8", "two.pem"]);
    // One that was sent before, and holds a key now.
    let mut w = World::new();
    w.write("notes", "x");
    assert_eq!(edits(&w), ["notes f"]);
    w.write("notes", key);
    assert_eq!(edits(&w), [""; 0]);
    // Landing something in its place is possible.
    assert!(matches!(w.go(&files(&[("notes", "theirs")])), Put::Done { kept: Some(_) }));
}

/// A name can be on the list for what was there before.
#[test]
fn what_an_agent_does_to_a_file_of_the_project_is_seen_also_if_one_of_that_name_was_private() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", "made\n")]));
    w.write("made", "here");
    let all = files(&[(".gitignore", ""), ("made", "there")]);
    w.go(&files(&[(".gitignore", "")]));
    assert!(fs::read_to_string(w.at(".knujia/private")).unwrap().contains("made"));
    assert!(matches!(w.go(&all), Put::Done { kept: Some(_) }));
    assert_eq!(edits(&w), [""; 0]);
    w.write("made", "better");
    assert_eq!(edits(&w), ["made f"]);
    fs::remove_file(w.at("made")).unwrap();
    assert_eq!(edits(&w), ["made -"]);
}

/// Otherwise it would be sent as an edit of whoever works here, and there is nothing to send.
#[test]
fn what_could_not_be_put_in_place_of_an_unreadable_file_is_no_edit() {
    let mut w = World::new();
    w.go(&files(&[("a", "1"), ("large", "1")]));
    fs::File::create(w.at("large")).unwrap().set_len(objects::MAX_FILE + 1).unwrap();
    let to = w.snapshot(&files(&[("a", "2"), ("large", "2")]));
    let folder = w.folder();
    let mut folder = folder.lock(Duration::ZERO).unwrap();
    let from = w.send(&mut folder);
    let (to, blobs) = w.answer(from, to);
    w.write("a", "mine");
    assert_eq!(put(&mut folder, &to, &blobs).unwrap(), Put::Changed);
    assert_eq!(folder.scan(None).unwrap().edits.into_keys().collect::<Vec<_>>(), ["a"]);
}

/// What the hub hasn't got from here stays where a person has it, whatever lands in its place.
#[test]
fn in_a_persons_folder_nothing_goes_that_only_they_have() {
    let ignore = (".gitignore", "*.log\n/out\nLocal\nCache\n");
    let mut w = World::new();
    let go = |w: &mut World, all: &Files| {
        let to = w.snapshot(all);
        let folder = w.folder().of_a_person();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let from = w.send(&mut folder);
        let (to, blobs) = w.answer(from, to);
        assert_eq!(put(&mut folder, &to, &blobs).unwrap(), DONE);
        // Nobody is told of a difference that isn't one for the project.
        assert_eq!(folder.scan(None).unwrap().edits, Edits::new());
    };
    let unread = |w: &World, mode| fs::set_permissions(w.at("unread"), fs::Permissions::from_mode(mode)).unwrap();
    let mut all = files(&[ignore, ("known", "1"), ("web/a", "1")]);
    go(&mut w, &all);
    for path in ["x.log", "out/deep/er", "y.log", ".env", "same.log", "Local", "Cache/own", "web/z.log"] {
        w.write(path, "mine");
    }
    w.write("unread", "mine");
    unread(&w, 0o000);
    fs::File::create(w.at("known")).unwrap().set_len(objects::MAX_FILE + 1).unwrap();
    let look = |w: &World| {
        unread(w, 0o600);
        let is = w.on_disk();
        unread(w, 0o000);
        is
    };
    let mine = |w: &World| {
        let mut is = look(w);
        is.retain(|_, (_, data)| data == b"mine" || data.len() as u64 > objects::MAX_FILE);
        is.into_keys().collect::<Vec<_>>()
    };
    let before = mine(&w);
    assert_eq!(before, [".env", "Cache/own", "Local", "known", "out/deep/er", "same.log", "unread", "web/z.log", "x.log", "y.log"]);
    // Files where they have files and directories, a directory where they have a file, and one that is the same.
    for text in ["theirs", "theirs again"] {
        all.extend(files(&[("x.log", text), ("out", text), ("y.log/a", text), (".env", text), ("same.log", "mine"), ("unread", text), ("known", text), ("web/a", text), ("web/new", text)]));
        if cfg!(target_os = "macos") {
            all.extend(files(&[("local", text), ("cache", text)]));
        }
        go(&mut w, &all);
        assert_eq!(mine(&w), before);
        assert!(["web/a", "web/new"].iter().all(|path| look(&w)[*path].1 == text.as_bytes()));
    }
    // The project gives them up again, and they are still nobody else's.
    go(&mut w, &files(&[("web/a", "1"), ("same.log", "mine")]));
    assert_eq!((mine(&w), w.kept()), (before, Files::new()));
    // Whoever wants to share one deletes its line. What is the same in both places is an ordinary file.
    let list = fs::read_to_string(w.at(".knujia/private")).unwrap();
    fs::write(w.at(".knujia/private"), list.replace("x.log\n", "\n")).unwrap();
    w.write("same.log", "more");
    assert_eq!(edits(&w), ["same.log f", "x.log f"]);
}

/// By the time it opens again, nobody knows any more what was ignored in it.
#[test]
fn what_cannot_be_looked_into_is_private_when_the_rules_change() {
    let mut w = World::new();
    w.go(&files(&[(".gitignore", "own\n"), ("web/a", "1"), ("sub/.gitignore", "mine\n")]));
    for path in ["web/own", "sub/own", "sub/mine"] {
        w.write(path, "private");
    }
    let mode = |w: &World, path: &str, mode| fs::set_permissions(w.at(path), fs::Permissions::from_mode(mode)).unwrap();
    mode(&w, "web", 0o000);
    mode(&w, "sub/.gitignore", 0o000);
    let to = files(&[(".gitignore", ""), ("web/a", "1"), ("sub/.gitignore", "mine\n")]);
    let tree = w.snapshot(&to);
    let folder = w.folder();
    let mut locked = folder.lock(Duration::ZERO).unwrap();
    locked.scan(None).unwrap();
    let (to, blobs) = w.answer(locked.tree(), tree);
    assert_eq!(put(&mut locked, &to, &blobs).unwrap(), DONE);
    mode(&w, "web", 0o700);
    mode(&w, "sub/.gitignore", 0o600);
    let scan = locked.scan(None).unwrap();
    assert_eq!(scan.edits, Edits::new());
    assert_eq!(scan.left_out.into_iter().map(|(path, _)| path).collect::<Vec<_>>(), ["sub", "web"]);
}

/// Otherwise one file makes everybody's looks take minutes.
#[test]
fn only_so_many_rules_count_and_it_says_so() {
    let mut w = World::new();
    let rules = |n: usize| (1..n).map(|i| format!("x{i}\n")).collect::<String>() + "last\n";
    let room = ignore::MOST_RULES;
    w.go(&files(&[(".gitignore", &rules(room)), ("web/.gitignore", "own\n")]));
    w.write("last", "");
    w.write("web/own", "");
    let look = |w: &World| {
        let scan = w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap();
        (scan.edits.into_keys().collect::<Vec<_>>(), scan.left_out.into_iter().map(|(path, _)| path).collect::<Vec<_>>())
    };
    assert_eq!(look(&w), (vec!["web/own".into()], vec!["web/.gitignore".into()]));
    // Somebody else lands more of them: what the last one hid stays here all the same.
    fs::remove_file(w.at("web/own")).unwrap();
    assert!(matches!(w.go(&files(&[(".gitignore", &rules(room + 1))])), Put::Done { .. }));
    assert_eq!(look(&w), (vec![], vec![".gitignore".into(), "last".into()]));
}

/// The other half of it: what was brought along is no more of an agent's than what the person has.
#[test]
fn what_an_agent_got_from_the_person_is_never_sent() {
    let mut main = World::new();
    let all = files(&[(".gitignore", "secrets.json\nconf/\nnode_modules/\n")]);
    main.go(&all);
    for path in [".env", "secrets.json", "conf/.env.local", "conf/port", "node_modules/x/.env", "node_modules/x/y"] {
        main.write(path, "main");
    }
    let mut new = World::new();
    new.go(&all);
    new.folder().beside(main.dir.path()).bring().unwrap();
    let mut is = new.on_disk();
    is.remove(".gitignore");
    assert_eq!(is.into_keys().collect::<Vec<_>>(), [".env", "conf/.env.local", "conf/port", "node_modules/x/.env", "node_modules/x/y", "secrets.json"]);
    new.write(".gitignore", "!.env\n");
    assert_eq!(edits(&new), [".gitignore f"]);
}

/// Whatever is in the other directory, the new one holds the snapshot, and nobody's edits.
#[test]
fn a_new_directory_takes_over_the_files_of_another() {
    for seed in seeds(20) {
        let (mut r, mut main, mut new) = (Random(seed), World::new(), World::new());
        let mut all = random_files(&mut r);
        all.insert("deep/er/x".into(), file("x"));
        all.insert("deep/y".into(), file("y"));
        main.go(&all);
        for _ in 0..r.below(4) {
            match r.below(6) {
                0 => _ = fs::remove_dir_all(main.at("deep/er")),
                1 => _ = fs::write(main.at("deep/er/new"), "edit"),
                2 => _ = fs::write(main.at("a"), "edit"),
                3 => _ = fs::remove_dir_all(main.at("deep/er")).and_then(|()| symlink(main.at("a"), main.at("deep/er"))),
                4 => _ = fs::set_permissions(main.at("deep"), fs::Permissions::from_mode(0o500)),
                _ => _ = fs::create_dir(main.at("deep/node_modules")).and_then(|()| fs::write(main.at("deep/node_modules/z"), "big")),
            }
        }
        let before = show(&main.on_disk());
        let tree = new.snapshot(&all);
        let (to, blobs) = new.answer(*objects::EMPTY_TREE, tree);
        let folder = new.folder().beside(main.dir.path());
        assert!(matches!(put(&mut folder.lock(Duration::ZERO).unwrap(), &to, &blobs).unwrap(), Put::Done { kept: None }), "seed {seed}");
        assert_eq!((show(&new.on_disk()), show(&main.on_disk())), (show(&all), before), "seed {seed}");
        assert!(edits(&new).is_empty(), "seed {seed}");
        fs::set_permissions(main.at("deep"), fs::Permissions::from_mode(0o700)).unwrap();
        new.write("deep/y", "mine");
        assert_eq!(edits(&new), ["deep/y f"]);
    }
}

#[test]
#[cfg(target_os = "macos")]
fn files_that_were_taken_over_keep_their_time_and_nobody_sends_them() {
    let (mut main, mut new) = (World::new(), World::new());
    let all = files(&[("src/a", "1"), ("src/b/c", "2"), ("src/changed", "3"), ("top", "4")]);
    main.go(&all);
    std::thread::sleep(Duration::from_millis(10));
    main.write("src/changed", "edit");
    main.write("src/node_modules/x", "big");
    let tree = new.snapshot(&all);
    let (to, blobs) = new.answer(*objects::EMPTY_TREE, tree);
    let folder = new.folder().beside(main.dir.path());
    let mut sent = 0;
    folder.lock(Duration::ZERO).unwrap().put(&to, &[], &mut |next| {
        sent += 1;
        Ok([(next[0], blobs[&next[0]].clone())].into())
    }).unwrap();
    assert_eq!(show(&new.on_disk()), show(&all));
    assert_eq!(sent, 1);
    for path in ["src/a", "src/b/c", "top"] {
        let time = |w: &World| fs::metadata(w.at(path)).unwrap().modified().unwrap();
        assert_eq!(time(&main), time(&new), "{path}");
    }
    // Another process died when it had just cloned a directory that nobody may write in.
    new.write(".knujia/moving/new/src/x", "left");
    fs::set_permissions(new.at(".knujia/moving/new/src"), fs::Permissions::from_mode(0o500)).unwrap();
    new.go(&files(&[("top", "5")]));
    assert_eq!(show(&new.on_disk()), ["top File 5"]);
}

#[test]
fn scan_known_sees_an_edit_without_waiting_on_events() {
    let mut w = World::new();
    w.go(&files(&[("a/b.txt", "before"), ("c.txt", "same")]));
    let folder = w.folder();
    folder.watch();
    assert!(folder.lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.is_empty());
    w.write("a/b.txt", "after");
    let scan = folder.lock(Duration::ZERO).unwrap().scan(Some(&["a/b.txt".into()])).unwrap();
    assert_eq!(scan.edits.len(), 1);
    assert!(scan.edits.contains_key("a/b.txt"));
    // Another edit made without naming it is still noticed by the next full scan.
    w.write("c.txt", "changed");
    let scan = folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();
    assert!(scan.edits.contains_key("c.txt"));
}

/// Numbers for 100,000 files: `cargo test --release -p knujia-folder -- --ignored --nocapture`
#[test]
#[ignore = "takes a while and prints numbers"]
fn how_fast() {
    let mut w = World::new();
    let all: Files = (0..100_000).map(|i| (format!("src/m{:02}/part{:02}/file_{i}.rs", i % 100, i / 100 % 100), file(&format!("fn f{i}() {{}}\n").repeat(40)))).collect();
    let tree = w.snapshot(&all);
    let time = |what: &str, run: &mut dyn FnMut()| {
        let mut times: Vec<f64> = (0..5).map(|_| { let start = Instant::now(); run(); start.elapsed().as_secs_f64() * 1000.0 }).collect();
        times.sort_by(f64::total_cmp);
        println!("{what}: {:.1} ms (best {:.1})", times[2], times[0]);
    };
    let start = Instant::now();
    w.folder().lock(Duration::ZERO).unwrap().fill(&w.store, tree).unwrap();
    println!("fill: {:.0} ms, index {} MB", start.elapsed().as_secs_f64() * 1000.0, fs::metadata(w.at(".knujia/index")).unwrap().len() >> 20);
    let mut other = World::new();
    other.snapshot(&all);
    let (to, blobs) = other.answer(*objects::EMPTY_TREE, tree);
    let start = Instant::now();
    put(&mut other.folder().beside(w.dir.path()).lock(Duration::ZERO).unwrap(), &to, &blobs).unwrap();
    println!("the same for another agent: {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    time("lock", &mut || drop(w.folder().lock(Duration::ZERO).unwrap()));
    time("lock and scan in a new process", &mut || assert!(w.folder().lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.is_empty()));
    let folder = w.folder();
    folder.watch();
    time("scan again", &mut || assert!(folder.lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.is_empty()));
    let mut n = 0;
    time("edit, scan, put", &mut || {
        n += 1;
        fs::write(w.at("src/m00/part00/file_0.rs"), format!("{n}")).unwrap();
        let mut folder = folder.lock(Duration::ZERO).unwrap();
        let tree = w.send(&mut folder);
        put(&mut folder, &Move { workspace: None, tree, on: None, files: Edits::new(), left_out: Edits::new() }, &Blobs::new()).unwrap();
    });
}

#[test]
fn locked_read_handles_duplicate_hashes_and_invalidation() {
    let mut w = World::new();
    let shared = "shared content across two files\n";
    let unique = "unique content\n";
    let shared_hash = Hash::of(shared.as_bytes());
    let unique_hash = Hash::of(unique.as_bytes());
    let empty_hash = Hash::of(b"");
    let link_target = "../target";
    let link_hash = Hash::of(link_target.as_bytes());
    w.write("a/sub/first.txt", shared);
    w.write("b/sub/second.txt", shared);
    w.write("a/sub/unique.txt", unique);
    w.write("a/sub/empty.txt", "");
    symlink(link_target, w.at("a/sub/link")).unwrap();

    let folder = w.folder();
    let mut locked = folder.lock(Duration::ZERO).unwrap();
    assert_eq!(locked.scan(None).unwrap().edits.len(), 5);
    locked.contents.clear();

    // Reading regular files, empty files, and symlinks works from disk fallback.
    assert_eq!(&*locked.read(shared_hash).unwrap(), shared.as_bytes());
    assert_eq!(&*locked.read(unique_hash).unwrap(), unique.as_bytes());
    assert_eq!(&*locked.read(empty_hash).unwrap(), b"");
    assert_eq!(&*locked.read(link_hash).unwrap(), link_target.as_bytes());

    // Changing the first duplicate still finds the hash in the second file.
    w.write("a/sub/first.txt", "modified first\n");
    assert_eq!(&*locked.read(shared_hash).unwrap(), shared.as_bytes());

    // Replacing a cached parent directory still reads the file when recreated with the same content.
    fs::remove_dir_all(w.at("a/sub")).unwrap();
    w.write("a/sub/unique.txt", unique);
    assert_eq!(&*locked.read(unique_hash).unwrap(), unique.as_bytes());

    // Changing the second duplicate too causes `changed`.
    w.write("b/sub/second.txt", "modified second\n");
    assert!(locked.read(shared_hash).unwrap_err().is("changed"));

    // Unknown hashes also fail with `changed`.
    assert!(locked.read(Hash::of(b"never existed")).unwrap_err().is("changed"));

    // Invalidation after `scan`: new edits are visible and stale hashes fail.
    let updated = "after rescan\n";
    let updated_hash = Hash::of(updated.as_bytes());
    w.write("c/deep/new.txt", updated);
    locked.scan(None).unwrap();
    locked.contents.clear();
    assert_eq!(&*locked.read(updated_hash).unwrap(), updated.as_bytes());
    assert!(locked.read(shared_hash).unwrap_err().is("changed"));

    // Invalidation after `put`: committed files are no longer edits.
    let to = w.snapshot(&files(&[("a/sub/first.txt", "modified first\n"), ("a/sub/unique.txt", unique), ("b/sub/second.txt", "modified second\n"), ("c/deep/new.txt", updated)]));
    let (mv, blobs) = w.answer(locked.tree(), to);
    assert_eq!(put(&mut locked, &mv, &blobs).unwrap(), DONE);
    locked.contents.clear();
    assert!(locked.read(updated_hash).unwrap_err().is("changed"));

    // Invalidation after `start_over`: all tracked files become edits again.
    locked.start_over(&[]).unwrap();
    locked.contents.clear();
    assert_eq!(&*locked.read(updated_hash).unwrap(), updated.as_bytes());
    assert_eq!(&*locked.read(unique_hash).unwrap(), unique.as_bytes());
}

#[test]
fn locked_give_serves_cached_and_disk_contents_without_duplicates() {
    let w = World::new();
    let shared = "same blob\n";
    let other = "other blob\n";
    let h_shared = Hash::of(shared.as_bytes());
    let h_other = Hash::of(other.as_bytes());
    let h_missing = Hash::of(b"not here");
    w.write("d1/a.txt", shared);
    w.write("d2/b.txt", shared);
    w.write("d2/c.txt", other);

    let folder = w.folder();
    let mut locked = folder.lock(Duration::ZERO).unwrap();
    locked.scan(None).unwrap();

    // Empty `wanted` is a no-op.
    let mut empty = HashSet::new();
    let mut called = 0usize;
    locked.give(&mut empty, &mut |_, _| { called += 1; Ok(()) }).unwrap();
    assert_eq!(called, 0);

    // Serves from in-memory scan contents when present.
    let mut wanted: HashSet<Hash> = [h_shared, h_other, h_missing].into_iter().collect();
    let mut got: HashMap<Hash, Vec<u8>> = HashMap::new();
    locked.give(&mut wanted, &mut |h, data| {
        assert!(got.insert(h, data.to_vec()).is_none(), "duplicate callback for {h}");
        Ok(())
    }).unwrap();
    assert_eq!(wanted, [h_missing].into_iter().collect());
    assert_eq!(got.get(&h_shared).map(Vec::as_slice), Some(shared.as_bytes()));
    assert_eq!(got.get(&h_other).map(Vec::as_slice), Some(other.as_bytes()));

    // Serves from disk when `contents` is cleared, and calls `take` once for duplicate files.
    locked.contents.clear();
    let mut wanted: HashSet<Hash> = [h_shared, h_other, h_missing].into_iter().collect();
    let mut got: HashMap<Hash, Vec<u8>> = HashMap::new();
    locked.give(&mut wanted, &mut |h, data| {
        assert!(got.insert(h, data.to_vec()).is_none(), "duplicate callback for {h}");
        Ok(())
    }).unwrap();
    assert_eq!(wanted, [h_missing].into_iter().collect());
    assert_eq!(got.get(&h_shared).map(Vec::as_slice), Some(shared.as_bytes()));
    assert_eq!(got.get(&h_other).map(Vec::as_slice), Some(other.as_bytes()));
}

#[test]
fn remove_all_handles_wide_deep_locked_and_missing_paths() {
    let w = World::new();
    let root = disk::open_root(w.dir.path()).unwrap();

    // Non-existent path succeeds.
    disk::remove_all(root.as_fd(), "does_not_exist").unwrap();

    // Single unlocked and permission-locked files.
    w.write("plain.txt", "ok");
    disk::remove_all(root.as_fd(), "plain.txt").unwrap();
    assert!(!w.at("plain.txt").exists());

    w.write("locked_mode.txt", "000");
    fs::set_permissions(w.at("locked_mode.txt"), fs::Permissions::from_mode(0o000)).unwrap();
    disk::remove_all(root.as_fd(), "locked_mode.txt").unwrap();
    assert!(!w.at("locked_mode.txt").exists());

    // Unix permission locks: 0o000, 0o400, 0o500 nested dirs with files and empty subdirs.
    w.write("perms/ro/a/file1", "1");
    w.write("perms/ro/b/file2", "2");
    fs::create_dir_all(w.at("perms/ro/empty_zero")).unwrap();
    fs::set_permissions(w.at("perms/ro/empty_zero"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(w.at("perms/ro/a"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(w.at("perms/ro/b"), fs::Permissions::from_mode(0o400)).unwrap();
    fs::set_permissions(w.at("perms/ro"), fs::Permissions::from_mode(0o500)).unwrap();
    fs::set_permissions(w.at("perms"), fs::Permissions::from_mode(0o000)).unwrap();
    disk::remove_all(root.as_fd(), "perms").unwrap();
    assert!(!w.at("perms").exists());

    // Wide parallel tree: > 1,000 subdirectories and > 2,000 files.
    {
        use rayon::prelude::*;
        let wide = w.at("wide");
        fs::create_dir_all(&wide).unwrap();
        (0..35usize).into_par_iter().for_each(|p| {
            let pkg = wide.join(format!("p_{p:02}"));
            for d in 0..29 {
                let dir = pkg.join(format!("d_{d:02}"));
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("a"), "a").unwrap();
                fs::write(dir.join("b"), "b").unwrap();
            }
        });
    }
    disk::remove_all(root.as_fd(), "wide").unwrap();
    assert!(!w.at("wide").exists());

    // Deeply nested tree with multiple top-level branches on a 256 KiB stack.
    let deep_root = w.at("deep_multi");
    deep(&deep_root.join("branch_a"), 600);
    deep(&deep_root.join("branch_b"), 200);
    let target = deep_root.clone();
    std::thread::Builder::new().stack_size(256 << 10).spawn(move || remove_all(&target)).unwrap().join().unwrap();
    assert!(!deep_root.exists());

    // macOS-specific locks: empty locked dir, locked single file, locked symlink preserving target lock.
    #[cfg(target_os = "macos")]
    {
        w.write("outside_target", "keep");
        let setup = "chflags uchg outside_target; \
            mkdir -p mac_locked/empty_dir mac_locked/sub; \
            echo 1 > mac_locked/sub/f; \
            ln -s ../outside_target mac_locked/link; \
            ln -s outside_target direct_link; \
            chflags -h uchg mac_locked/link direct_link; \
            chmod +a 'everyone deny delete,writesecurity' mac_locked/empty_dir; \
            chflags uchg mac_locked/empty_dir; \
            chmod +a 'everyone deny delete,delete_child,list,search,readattr,writeattr,writesecurity' mac_locked/sub; \
            chmod +a 'everyone deny delete,delete_child' mac_locked; \
            chflags uchg mac_locked";
        let out = std::process::Command::new("sh").args(["-c", setup]).current_dir(w.at("")).output().unwrap();
        assert!(out.stderr.is_empty(), "{out:?}");
        disk::remove_all(root.as_fd(), "mac_locked").unwrap();
        assert!(fs::symlink_metadata(w.at("mac_locked")).is_err());
        disk::remove_all(root.as_fd(), "direct_link").unwrap();
        assert!(fs::symlink_metadata(w.at("direct_link")).is_err());
        // Target of the locked symlinks must remain locked.
        assert!(fs::write(w.at("outside_target"), "changed").is_err());
        disk::remove_all(root.as_fd(), "outside_target").unwrap();
        assert!(fs::symlink_metadata(w.at("outside_target")).is_err());
    }
}

/// Baseline/after benchmark for `Locked::read`:
/// `cargo test --release -p knujia-folder bench_locked_read -- --ignored --nocapture`
#[test]
#[ignore = "prints release benchmark numbers"]
fn bench_locked_read() {
    let w = World::new();
    let mut expected_bytes = 0usize;
    for m in 0..10 {
        for s in 0..6 {
            let dir = w.at(&format!("src/mod_{m:02}/sub_{s:02}"));
            fs::create_dir_all(&dir).unwrap();
            for f in 0..50 {
                let text = format!("pub fn f_{m:02}_{s:02}_{f:02}() -> usize {{ {} }}\n", m * 10_000 + s * 100 + f);
                expected_bytes += text.len();
                fs::write(dir.join(format!("file_{f:02}.rs")), text).unwrap();
            }
        }
    }
    let folder = w.folder();
    let hashes: Vec<Hash> = {
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        let scan = locked.scan(None).unwrap();
        assert_eq!(scan.edits.len(), 3_000);
        scan.edits.values().flatten().map(|f| f.hash).collect()
    };
    let mut times_ms = Vec::with_capacity(5);
    for run in 0..5 {
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        locked.contents.clear();
        let start = Instant::now();
        let mut total = 0usize;
        for &hash in &hashes {
            total += locked.read(hash).unwrap().len();
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(std::hint::black_box(total), expected_bytes);
        println!("bench_locked_read run {}: {:.2} ms", run + 1, ms);
        times_ms.push(ms);
    }
    times_ms.sort_by(f64::total_cmp);
    println!("bench_locked_read (3000 files, 60 subdirs): median {:.2} ms (best {:.2} ms)", times_ms[2], times_ms[0]);
}

/// Baseline/after benchmark for `disk::remove_all`:
/// `cargo test --release -p knujia-folder bench_remove_all -- --ignored --nocapture`
#[test]
#[ignore = "prints release benchmark numbers"]
fn bench_remove_all() {
    use rayon::prelude::*;
    let make_tree = |root: &Path| {
        fs::create_dir_all(root).unwrap();
        // 50 packages x 20 dirs = 1,000 subdirs; 5 files/dir = 5,000 files.
        (0..50usize).into_par_iter().for_each(|p| {
            let pkg = root.join(format!("pkg_{p:02}"));
            fs::create_dir_all(&pkg).unwrap();
            for f in 0..5 {
                fs::write(pkg.join(format!("index_{f}.js")), format!("export const p = {p}_{f};\n")).unwrap();
            }
            for d in 0..10 {
                let dir = pkg.join(format!("lib_{d:02}"));
                fs::create_dir_all(&dir).unwrap();
                for f in 0..5 {
                    fs::write(dir.join(format!("file_{f}.js")), format!("export const d = {p}_{d}_{f};\n")).unwrap();
                }
            }
            let nested = pkg.join("nested");
            fs::create_dir_all(&nested).unwrap();
            for f in 0..5 {
                fs::write(nested.join(format!("file_{f}.js")), format!("export const n = {p}_{f};\n")).unwrap();
            }
            for s in 0..8 {
                let dir = nested.join(format!("sub_{s:02}"));
                fs::create_dir_all(&dir).unwrap();
                for f in 0..5 {
                    fs::write(dir.join(format!("file_{f}.js")), format!("export const s = {p}_{s}_{f};\n")).unwrap();
                }
            }
        });
    };

    let mut unlocked_ms = Vec::with_capacity(5);
    for run in 0..5 {
        let dir = TempDir::new().unwrap();
        make_tree(&dir.path().join("tree"));
        let above = disk::open_root(dir.path()).unwrap();
        let start = Instant::now();
        disk::remove_all(above.as_fd(), "tree").unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(!dir.path().join("tree").exists());
        println!("bench_remove_all unlocked run {}: {:.2} ms", run + 1, ms);
        unlocked_ms.push(ms);
    }
    unlocked_ms.sort_by(f64::total_cmp);
    println!("bench_remove_all unlocked (1000 dirs, 5000 files): median {:.2} ms (best {:.2} ms)", unlocked_ms[2], unlocked_ms[0]);

    let mut locked_ms = Vec::with_capacity(5);
    for run in 0..5 {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("locked_tree");
        for d in 0..20 {
            let sub = target.join(format!("d_{d:02}"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..5 {
                fs::write(sub.join(format!("f_{f}.txt")), format!("data {d} {f}\n")).unwrap();
            }
            fs::set_permissions(&sub, fs::Permissions::from_mode(if d % 2 == 0 { 0o500 } else { 0o000 })).unwrap();
        }
        #[cfg(target_os = "macos")]
        {
            let lock_cmd = "chmod +a 'everyone deny delete,delete_child' d_00 d_02; chflags uchg d_00 d_02 .";
            let out = std::process::Command::new("sh").args(["-c", lock_cmd]).current_dir(&target).output().unwrap();
            assert!(out.stderr.is_empty(), "{out:?}");
        }
        let above = disk::open_root(dir.path()).unwrap();
        let start = Instant::now();
        disk::remove_all(above.as_fd(), "locked_tree").unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(!target.exists());
        println!("bench_remove_all locked run {}: {:.2} ms", run + 1, ms);
        locked_ms.push(ms);
    }
    locked_ms.sort_by(f64::total_cmp);
    println!("bench_remove_all locked (20 dirs, 100 files): median {:.2} ms (best {:.2} ms)", locked_ms[2], locked_ms[0]);
}
