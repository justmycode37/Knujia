//! Against real repositories, with the `git` that is installed.

use knujia_core::ids::{ChangeId, TaskId};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, NewObjects, Source, Tree, find, walk};
use knujia_core::sealed::Keys;
use knujia_core::{Hash, Result};
use knujia_git::{Came, Change, Commit, Mirror, Past, addresses, hooks, is_all_in, left_out, pack, place, repository, shared, with_other_ends, without_password};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

fn git_bytes(dir: &Path, args: &[&str], input: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .args(["-c", "user.name=Ann Lee", "-c", "user.email=ann@example.org", "-c", "init.defaultBranch=main", "-c", "protocol.file.allow=always", "-c", "gc.auto=0", "-c", "core.ignoreCase=false"])
        .arg("-C")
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
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).into()) }
}

fn git_with(dir: &Path, args: &[&str], input: &[u8]) -> std::result::Result<String, String> {
    git_bytes(dir, args, input).map(|out| String::from_utf8_lossy(&out).trim_end().to_string())
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_with(dir, args, b"").unwrap_or_else(|error| panic!("git {args:?}: {error}"))
}

/// A project without a hub: its store, its trunk, and its mirror.
struct Project {
    store: MemoryStore,
    trunk: Vec<Change>,
    mirror: Mirror,
    past: Past,
    dir: PathBuf,
}

impl Project {
    fn new(dir: PathBuf, remote: Option<&Path>) -> Project {
        let mirror = Mirror::open(&dir, "main", remote.map(|r| r.to_str().unwrap())).unwrap();
        Project { store: MemoryStore::default(), trunk: vec![], mirror, past: Past::of(&dir), dir }
    }

    fn tree(&self) -> Hash {
        self.trunk.last().map_or(*EMPTY_TREE, |c| c.tree)
    }

    fn edit(&mut self, files: &[(&str, Option<(Kind, &[u8])>)]) -> Hash {
        let mut draft = Draft::new(&self.store);
        let edits: Edits = files.iter().map(|(path, file)| (path.to_string(), file.map(|(kind, data)| FileRef { kind, hash: draft.put_blob(data) }))).collect();
        let applied = draft.apply(self.tree(), &edits).unwrap();
        assert!(applied.collisions.is_empty(), "{:?}", applied.collisions);
        let new = draft.new;
        self.store.keep(new);
        applied.tree
    }

    fn land(&mut self, tree: Hash, summary: &str) -> &mut Change {
        let id = ChangeId(self.trunk.len() as i64 + 1);
        self.trunk.push(Change {
            id,
            tree,
            author: "opus-1".into(),
            person: false,
            on_behalf_of: None,
            model: "claude-opus-5-6".into(),
            at: 1_700_000_000_000 + id.0 * 1000,
            summary: summary.into(),
            why: String::new(),
            ruled_out: String::new(),
            task: None,
            reviewers: vec![],
            origin: None,
        });
        self.trunk.last_mut().unwrap()
    }

    fn write(&mut self, path: &str, text: &str) {
        let tree = self.edit(&[(path, Some((Kind::File, text.as_bytes())))]);
        self.land(tree, &format!("Write {path}"));
    }

    fn land_commit(&mut self, tree: Hash, commit: Commit) {
        let change = self.land(tree, &commit.summary);
        (change.author, change.person, change.at, change.why, change.model) = (commit.author, true, commit.at, commit.why, String::new());
        change.origin = Some(commit.origin);
    }

    fn import(&mut self, from: &Path) {
        self.take_in(Came::Folder(from)).unwrap();
    }

    /// The same without looking into the folder. Each piece comes twice, as if nobody had heard of the first.
    fn receive(&mut self, from: &Path) -> Result<()> {
        let mut packed = pack(from)?;
        let head = packed.head.clone();
        packed.each(1000, |at, piece| {
            self.mirror.receive(&head, at, &piece)?;
            self.mirror.receive(&head, at, &piece)
        })?;
        self.take_in(Came::Sent { head: &packed.head, shallow: &packed.shallow })
    }

    fn take_in(&mut self, from: Came) -> Result<()> {
        let (mut commits, mut in_git) = (vec![], vec![]);
        self.mirror
            .import(from, Duration::from_secs(300), &mut self.store, |store: &mut MemoryStore, mut new: NewObjects, commit| {
                in_git.extend(std::mem::take(&mut new.in_git));
                store.keep(new);
                commits.extend(commit);
                Ok(())
            })?;
        for (hash, (size, name)) in in_git {
            let data = self.past.content(&name).unwrap();
            assert_eq!((Hash::of(&data), data.len()), (hash, size));
            self.store.0.blobs.insert(hash, data.into());
        }
        commits.into_iter().for_each(|c| self.land_commit(c.tree, c));
        Ok(())
    }

    fn add(&self) {
        let last = self.mirror.last();
        let new: Vec<Change> = self.trunk.iter().filter(|c| c.id > last).cloned().collect();
        self.mirror.add(&new, &self.store).unwrap();
    }

    /// Lands what people pushed, merged with trunk, until there is nothing new.
    fn exchange(&mut self) {
        self.add();
        while let Some(commit) = self.mirror.exchange().unwrap() {
            let news = self.mirror.incoming(&commit, &self.store).unwrap();
            self.store.keep(news.objects);
            let mut draft = Draft::new(&self.store);
            let (tree, merged) = knujia_core::merge::merge_trees(&mut draft, news.base, news.commit.tree, self.tree(), &Default::default()).unwrap();
            assert!(merged.conflicts.is_empty(), "{:?}", merged.conflicts);
            let new = draft.new;
            self.store.keep(new);
            self.land_commit(tree, news.commit);
            self.add();
        }
    }

    fn head(&self) -> String {
        git(&self.dir, &["rev-parse", "main"])
    }

    /// Every file that Git has at a commit, by path: mode and content.
    fn in_git(&self, commit: &str) -> BTreeMap<String, (String, Vec<u8>)> {
        let list = git(&self.dir, &["ls-tree", "-r", "-z", commit]);
        let files: Vec<_> = list.split('\0').filter_map(|line| line.split_once('\t')).map(|(info, path)| (info.split(' ').collect::<Vec<_>>(), path)).collect();
        let names: String = files.iter().map(|(info, _)| format!("{}\n", info[2])).collect();
        let contents = git_bytes(&self.dir, &["cat-file", "--batch"], names.as_bytes()).unwrap();
        let mut rest = contents.as_slice();
        let mut out = BTreeMap::new();
        for (info, path) in files {
            let end = rest.iter().position(|c| *c == b'\n').unwrap();
            let size: usize = String::from_utf8_lossy(&rest[..end]).rsplit_once(' ').unwrap().1.parse().unwrap();
            out.insert(path.to_string(), (info[0].to_string(), rest[end + 1..][..size].to_vec()));
            rest = &rest[end + 1 + size + 1..];
        }
        out
    }

    fn in_knujia(&self, tree: Hash) -> BTreeMap<String, (String, Vec<u8>)> {
        let mut out = BTreeMap::new();
        walk(&self.store, tree, &mut |path, file| {
            let mode = match file.kind {
                Kind::File | Kind::Sealed => "100644",
                Kind::Executable => "100755",
                Kind::Link => "120000",
            };
            out.insert(path.into(), (mode.into(), self.store.blob(file.hash)?.to_vec()));
            Ok(())
        })
        .unwrap();
        out
    }
}

/// A clone where a person works.
struct Person(PathBuf);

impl Person {
    fn clone(from: &Path, to: PathBuf) -> Person {
        git(from.parent().unwrap(), &["clone", "-q", from.to_str().unwrap(), to.to_str().unwrap()]);
        Person(to)
    }

    fn commit(&self, path: &str, text: &str, message: &str) {
        std::fs::create_dir_all(self.0.join(path).parent().unwrap()).unwrap();
        std::fs::write(self.0.join(path), text).unwrap();
        git(&self.0, &["add", "-A"]);
        git(&self.0, &["commit", "-q", "-m", message]);
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.0, args)
    }
}

fn bare(dir: &TempDir, name: &str) -> PathBuf {
    git(dir.path(), &["init", "-q", "--bare", "-b", "main", name]);
    dir.path().join(name)
}

/// An address of the repositories in this directory, as if they were on another computer.
fn far(dir: &TempDir) -> String {
    let (listener, root) = (TcpListener::bind("127.0.0.1:0").unwrap(), dir.path().to_path_buf());
    let address = format!("git://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // "003agit-upload-pack /there\0host=127.0.0.1\0"
            let mut line = [0; 4];
            (&stream).read_exact(&mut line).unwrap();
            let mut line = vec![0; usize::from_str_radix(std::str::from_utf8(&line).unwrap(), 16).unwrap() - 4];
            (&stream).read_exact(&mut line).unwrap();
            let line = String::from_utf8(line).unwrap();
            let (what, path) = line.split('\0').next().unwrap().split_once(" /").unwrap();
            let [input, output] = [stream.try_clone().unwrap(), stream].map(|end| Stdio::from(OwnedFd::from(end)));
            _ = Command::new("git").arg(what.trim_start_matches("git-")).arg(root.join(path)).stdin(input).stdout(output).stderr(Stdio::null()).status();
        }
    });
    address
}

fn random(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    move |n| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    }
}

#[test]
fn a_commit_says_who_and_why_and_never_changes_its_form() {
    let dir = TempDir::new().unwrap();
    let mut p = Project::new(dir.path().join("m"), None);
    // The beginning of a project has no files and no commit.
    p.land(*EMPTY_TREE, "Create p");
    let tree = p.edit(&[("a.txt", Some((Kind::File, b"1\n"))), ("run", Some((Kind::Executable, b"#!/bin/sh\n"))), ("to", Some((Kind::Link, b"a.txt")))]);
    let change = p.land(tree, "Begin");
    change.why = "It has to\nbegin.\0".into();
    change.ruled_out = "Not beginning.".into();
    change.task = Some(TaskId(4));
    change.reviewers = vec!["neon-1 (gemini-4-neon)".into()];
    let tree = p.edit(&[("a.txt", None)]);
    let change = p.land(tree, "Take a.txt out");
    (change.author, change.person, change.model) = ("Zoë <x> Müller".into(), true, String::new());
    p.add();
    assert_eq!(
        git(&p.dir, &["log", "--format=%an <%ae> %cn %at%n%B", "main"]),
        "Zoë x Müller <zo--x-m-ller@people.knujia.invalid> Zoë x Müller 1700000003\nTake a.txt out\n\nKnujia-Change: C3\n\n\
         opus-1 <opus-1@agents.knujia.invalid> opus-1 1700000002\nBegin\n\nIt has to\nbegin.\n\nRuled out: Not beginning.\n\n\
         Knujia-Change: C2\nKnujia-Task: T4\nKnujia-Model: claude-opus-5-6\nReviewed-by: neon-1 (gemini-4-neon)"
    );
    // If this fails, every mirror out there would no longer fit its remote.
    assert_eq!(p.head(), "a508ebf03c813ba459166948d467a0297b9b0c65");
    git(&p.dir, &["fsck", "--strict"]);
}

#[test]
fn what_agents_make_goes_out_in_the_name_of_their_person() {
    let dir = TempDir::new().unwrap();
    let mut p = Project::new(dir.path().join("m"), None);
    let tree = p.edit(&[("a.txt", Some((Kind::File, b"1\n")))]);
    let change = p.land(tree, "Begin");
    (change.on_behalf_of, change.model) = (Some("Pat <pat@example.org>".into()), String::new());
    p.add();
    assert_eq!(
        git(&p.dir, &["log", "--format=%an <%ae> %cn <%ce>%n%B", "main"]),
        "Pat <pat@example.org> Pat <pat@example.org>\nBegin\n\nKnujia-Change: C1\nCo-authored-by: opus-1 <opus-1@agents.knujia.invalid>"
    );
}

#[test]
fn a_lost_mirror_grows_back_the_same() {
    let dir = TempDir::new().unwrap();
    let mut p = Project::new(dir.path().join("m"), None);
    for i in 0..8 {
        p.write(&format!("d{}/f{i}", i % 3), &i.to_string());
        p.add();
    }
    let head = p.head();
    // An older state than the commits, as after a crash.
    std::fs::write(p.dir.join("knujia.json"), "{").unwrap();
    p.mirror = Mirror::open(&p.dir, "main", None).unwrap();
    assert_eq!(p.mirror.last(), ChangeId(0));
    p.add();
    assert_eq!(p.head(), head);
    // Nothing left at all, and everything at once instead of one by one.
    std::fs::remove_dir_all(&p.dir).unwrap();
    p.mirror = Mirror::open(&p.dir, "main", None).unwrap();
    p.add();
    assert_eq!((p.head(), p.mirror.last()), (head, ChangeId(8)));
    p.mirror = Mirror::open(&p.dir, "main", None).unwrap();
    assert_eq!(p.mirror.last(), ChangeId(8));
}

/// A store that breaks after some reads, as if the hub was killed there.
struct Broken<'a>(&'a MemoryStore, std::cell::Cell<usize>);

impl Source for Broken<'_> {
    fn tree(&self, hash: Hash) -> knujia_core::Result<Arc<Tree>> {
        self.0.tree(hash)
    }

    fn blob(&self, hash: Hash) -> knujia_core::Result<Arc<[u8]>> {
        let left = self.1.get().checked_sub(1).ok_or_else(|| knujia_core::err!("broken", "No more."))?;
        self.1.set(left);
        self.0.blob(hash)
    }
}

#[test]
fn an_interrupted_mirror_goes_on_where_it_was() {
    let dir = TempDir::new().unwrap();
    let mut whole = Project::new(dir.path().join("whole"), None);
    (0..6).for_each(|i| whole.write(&format!("f{i}"), &i.to_string()));
    whole.add();
    let part = Mirror::open(&dir.path().join("part"), "main", None).unwrap();
    for reads in [0, 2, 5] {
        assert!(part.add(&whole.trunk, &Broken(&whole.store, reads.into())).unwrap_err().is("broken"));
        assert_eq!(part.last(), ChangeId(0));
    }
    part.add(&whole.trunk[..4], &whole.store).unwrap();
    assert!(part.add(&whole.trunk, &Broken(&whole.store, 1.into())).is_err());
    part.add(&whole.trunk, &whole.store).unwrap();
    assert_eq!(git(&dir.path().join("part"), &["rev-parse", "main"]), whole.head());
    let left: Vec<_> = std::fs::read_dir(dir.path().join("part")).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).filter(|f| f.starts_with("fast_import_crash")).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn random_histories_go_out_and_come_back_the_same() {
    for seed in 0..3 {
        let mut r = random(seed);
        let dir = TempDir::new().unwrap();
        let mut p = Project::new(dir.path().join("m"), None);
        let names = ["a", "b", "a/x", "a/y z", "b/\"q\"", "ü/ö", "d/e/f", "d/e", "-x", "d/ends in space ", "日本"];
        for i in 0..40 {
            let now = p.in_knujia(p.tree());
            let mut edits: BTreeMap<&str, Option<(Kind, Vec<u8>)>> = BTreeMap::new();
            for _ in 0..r(4) {
                let name = names[r(names.len())];
                // Make room: a file and a directory can't have the same name.
                for other in now.keys().filter(|o| o.starts_with(&format!("{name}/")) || name.starts_with(&format!("{o}/"))) {
                    edits.insert(names.iter().find(|n| *n == other).unwrap(), None);
                }
                edits.retain(|o, file| file.is_none() || !(o.starts_with(&format!("{name}/")) || name.starts_with(&format!("{o}/"))));
                let kind = [Kind::File, Kind::Executable, Kind::Link][r(3)];
                let data: Vec<u8> = if kind == Kind::Link { b"a/x".to_vec() } else { (0..r(40)).map(|_| r(256) as u8).collect() };
                edits.insert(name, (r(4) > 0).then_some((kind, data)));
            }
            let edits: Vec<_> = edits.iter().map(|(path, file)| (*path, file.as_ref().map(|(kind, data)| (*kind, data.as_slice())))).collect();
            let tree = p.edit(&edits);
            p.land(tree, &format!("Step {i}"));
            if r(10) == 0 {
                p.add();
            }
        }
        p.add();
        assert_eq!(p.in_git("main"), p.in_knujia(p.tree()), "seed {seed}");
        git(&p.dir, &["fsck", "--strict"]);

        let mut q = Project::new(dir.path().join("q"), None);
        q.import(&p.dir);
        q.add();
        assert_eq!(q.head(), p.head(), "seed {seed}");
        // Changes before the first file have no commit.
        let first = p.trunk.iter().position(|c| c.tree != *EMPTY_TREE).unwrap();
        let trees = |p: &Project, skip| p.trunk.iter().skip(skip).map(|c| (c.summary.clone(), c.at, c.tree)).collect::<Vec<_>>();
        assert_eq!(trees(&q, 0), trees(&p, first), "seed {seed}");
    }
}

/// A repository with everything that Git allows and Knujia doesn't.
fn odd_repository(dir: &TempDir) -> PathBuf {
    let repo = bare(dir, "odd");
    let who = "committer Zoë <z@z> 1600000000 +0200\n";
    let merge = "Merge\n\nAll of it.\n\nSigned-off-by: Z <z@z>\n";
    let stream = format!(
        "blob\nmark :1\ndata 2\n1\n\nblob\nmark :2\ndata 2\n2\n\n\
         commit refs/heads/main\nmark :10\n{who}data 5\nBegin\nM 100644 :1 a.txt\nM 100644 :2 A.txt\nM 100755 :1 run\nM 120000 :1 link\nM 160000 1111111111111111111111111111111111111111 lib\nM 100644 :1 \"back\\\\slash\"\nM 100644 :1 \"not\\377utf8\"\nM 100644 :1 file\n\n\
         commit refs/heads/main\nmark :11\n{who}data 5\nEmpty\n\n\
         commit refs/heads/side\nmark :12\n{who}data 4\nSide\nfrom :10\nM 100644 :2 side.txt\n\n\
         commit refs/heads/main\nmark :13\n{who}data {}\n{merge}\nfrom :11\nmerge :12\nM 100644 :2 side.txt\nR a.txt moved.txt\nM 160000 2222222222222222222222222222222222222222 file\nM 160000 2222222222222222222222222222222222222222 lib\n\ndone\n",
        merge.len()
    );
    git_with(&repo, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();
    repo
}

#[test]
fn a_history_comes_in_and_goes_on() {
    let dir = TempDir::new().unwrap();
    let repo = odd_repository(&dir);
    let original = git(&repo, &["rev-parse", "main"]);
    let mut p = Project::new(dir.path().join("m"), None);
    p.import(&repo);
    let view: Vec<_> = p.trunk.iter().map(|c| (c.author.as_str(), c.summary.as_str(), c.why.as_str(), c.at)).collect();
    assert_eq!(view, [("Zoë", "Begin", "", 1_600_000_000_000), ("Zoë", "Empty", "", 1_600_000_000_000), ("Zoë", "Merge", "All of it.", 1_600_000_000_000)]);
    let names = |p: &Project, i: usize| p.in_knujia(p.trunk[i].tree).into_keys().collect::<Vec<_>>();
    // "a.txt" and "A.txt" can't live side by side, so the first commit has neither.
    assert_eq!(names(&p, 0), ["file", "link", "run"]);
    assert_eq!(names(&p, 2), ["link", "moved.txt", "run", "side.txt"]);
    p.add();
    assert_eq!(p.head(), original);

    // What Knujia can't hold is still there after its own changes.
    p.write("new.txt", "x");
    p.write("run", "y");
    // Only its case changes, which is nothing at all for a Mac.
    let tree = p.edit(&[("moved.txt", None), ("Moved.txt", Some((Kind::File, b"1\n")))]);
    p.land(tree, "Rename it");
    p.add();
    let list = git(&p.dir, &["diff-tree", "-r", "--name-status", "--no-renames", &original, "main"]);
    assert_eq!(list, "A\tMoved.txt\nD\tmoved.txt\nA\tnew.txt\nM\trun");
    assert_eq!(git(&p.dir, &["rev-list", "--count", "--first-parent", "main"]), "6");

    // And with a new mirror, as long as somebody has the old commits.
    let head = p.head();
    let error = {
        let empty = Mirror::open(&dir.path().join("m2"), "main", None).unwrap();
        empty.add(&p.trunk, &p.store).unwrap_err()
    };
    assert!(error.is("git_history_missing"), "{error:?}");
    p.mirror = Mirror::open(&dir.path().join("m3"), "main", Some(repo.to_str().unwrap())).unwrap();
    p.dir = dir.path().join("m3");
    p.add();
    assert_eq!(p.head(), head);
}

#[test]
fn a_history_comes_in_however_git_keeps_it() {
    let dir = TempDir::new().unwrap();
    let at = |name: &str| dir.path().join(name);
    let whole = bare(&dir, "whole");
    let person = Person::clone(&whole, at("person"));
    let long = |n: usize| format!("{n} {}", "long enough ".repeat(20));
    // So many that more than one reader begins, and most of them are only there for one commit.
    (0..110).for_each(|n| std::fs::write(at("person").join(format!("f{n}")), long(n)).unwrap());
    git(&at("person"), &["add", "."]);
    (1..=5).for_each(|n| person.commit("f0", &long(n * 1000), &format!("Step {n}")));
    let loose = at("person");
    git(dir.path(), &["clone", "-q", "--no-local", "person", "packed"]);
    git(dir.path(), &["clone", "-q", "--shared", "person", "borrows"]);
    git(dir.path(), &["clone", "-q", "--no-local", "person", "both"]);
    git(&at("both"), &["commit", "-q", "--allow-empty", "-m", "One more"]);
    git(&loose, &["worktree", "add", "-q", "--detach", "../tree"]);
    git(dir.path(), &["clone", "-q", "--no-local", "--depth", "3", "person", "short"]);
    // Somebody is tidying up in it: what was found isn't all there, but its owner has it.
    git(dir.path(), &["clone", "-q", "--shared", "person", "half"]);
    std::fs::create_dir_all(at("half/.git/objects/pack")).unwrap();
    std::fs::write(at("half/.git/objects/pack/pack-1111111111111111111111111111111111111111.idx"), "nothing").unwrap();

    for (name, count) in [("person", 5), ("packed", 5), ("borrows", 5), ("both", 6), ("tree", 5), ("short", 3), ("half", 5)] {
        let mut p = Project::new(at(&format!("{name}.git")), None);
        // What an import that was interrupted has left behind.
        std::fs::create_dir_all(at(&format!("{name}.past/objects/pack"))).unwrap();
        std::fs::write(at(&format!("{name}.past/HEAD")), "ref: ").unwrap();
        p.import(&at(name));
        assert_eq!(p.trunk.len(), count, "{name}");
        let first = if name == "short" { 3 } else { 1 };
        assert_eq!(p.in_knujia(p.trunk[0].tree)["f0"].1, long(first * 1000).as_bytes(), "{name}");
        p.add();
        assert_eq!(p.head(), git(&at(name), &["rev-parse", "HEAD"]), "{name}");
        assert_eq!(p.in_git("main"), p.in_knujia(p.tree()), "{name}");
        let mut sent = Project::new(at(&format!("{name}-sent.git")), None);
        sent.receive(&at(name)).unwrap();
        let all = |p: &Project| p.trunk.iter().map(|c| (c.tree, c.at, c.origin.clone())).collect::<Vec<_>>();
        assert_eq!(all(&sent), all(&p), "{name}");
        sent.add();
        assert_eq!(sent.head(), p.head(), "{name}");
        git(&sent.dir, &["fsck", "--full"]);
        // Nothing of ours needs the place that it came from.
        std::fs::remove_dir_all(&p.dir).unwrap();
        p.mirror = Mirror::open(&p.dir, "main", None).unwrap();
        p.add();
        git(&p.dir, &["fsck", "--full"]);
        assert!(!p.dir.join("objects/info/alternates").exists());
    }
}

#[test]
fn a_piece_of_a_history_does_not_wait_for_a_remote_that_says_nothing() {
    let dir = TempDir::new().unwrap();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("git://{}/there.git", silent.local_addr().unwrap());
    let mirror = Mirror::open(&dir.path().join("m.git"), "main", Some(&address)).unwrap();
    std::thread::scope(|scope| {
        let talks = scope.spawn(|| mirror.exchange());
        let line = silent.accept().unwrap();
        mirror.receive(&"a".repeat(40), 0, b"x").unwrap();
        mirror.forget_sent();
        assert!(!talks.is_finished());
        mirror.stop();
        assert!(talks.join().unwrap().is_err());
        drop(line);
    });
}

/// Git passes on all of it, and it would be in our memory several times.
#[test]
fn a_server_that_does_not_stop_talking_is_left() {
    let line = |text: &str| format!("{:04x}{text}", text.len() + 4);
    let name = "a".repeat(40);
    let refs = |more: usize| {
        let more: String = (0..more).map(|n| line(&format!("{name} refs/heads/{n}/refs/heads/main\n"))).collect();
        line(&format!("{name} refs/heads/main\0side-band-64k\n")) + &more + "0000"
    };
    let messages = line("NAK\n") + &line(&format!("\u{2}{}\n", "x".repeat(1000))).repeat(2000) + "0000";
    for (names, messages) in [(refs(30_000), String::new()), (refs(0), messages)] {
        let dir = TempDir::new().unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("git://{}/there.git", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in server.incoming().flatten() {
                _ = (&stream).read(&mut [0; 1000]);
                _ = (&stream).write_all(names.as_bytes());
                // Whoever only wanted the names says so, and everybody else what they want.
                let mut wants = vec![];
                while wants != b"0000" && !wants.ends_with(b"0009done\n") && matches!((&stream).take(1).read_to_end(&mut wants), Ok(1)) {}
                if wants.ends_with(b"done\n") {
                    _ = (&stream).write_all(messages.as_bytes());
                }
            }
        });
        let mirror = Mirror::open(&dir.path().join("m.git"), "main", Some(&address)).unwrap();
        let error = mirror.exchange().unwrap_err();
        assert!(error.message.contains("doesn't stop talking"), "{error:?}");
        assert!(["answer", "said"].iter().all(|file| !dir.path().join("m.git/knujia").with_extension(file).exists()));
    }
}

/// Whoever sends a history can make it by hand, small on its way and endless to read.
#[test]
fn a_hostile_history_ends_before_it_takes_everything() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let commit = |tree: &str| git(&repo, &["commit-tree", tree, "-m", "x"]);
    let mktree = |entries: String| git_with(&repo, &["mktree"], entries.as_bytes()).unwrap();
    let blob = |data: &[u8]| git_with(&repo, &["hash-object", "-w", "--stdin"], data).unwrap();
    let import = |head: &str, name: &str| {
        git(&repo, &["update-ref", "refs/heads/main", head]);
        let mut p = Project::new(dir.path().join(name), None);
        let done = p.receive(&repo);
        (p, done)
    };
    let one = blob(b"1\n");
    // Ten entries in six levels: a million files in a few hundred bytes. More would be no better test,
    // and a mistake would take the memory of whoever runs it.
    let ten = |kind: &str, of: &str| (0..10).map(|n| format!("{kind} {of}\t{n}\n")).collect::<String>();
    let trees = (0..5).fold(mktree(ten("100644 blob", &one)), |tree, _| mktree(ten("040000 tree", &tree)));
    assert!(import(&commit(&trees), "trees").1.unwrap_err().is("git_too_large"));
    // Also if they are only in the past.
    let after = git(&repo, &["commit-tree", &mktree(format!("100644 blob {one}\ta\n")), "-p", &commit(&trees), "-m", "y"]);
    assert!(import(&after, "past").1.unwrap_err().is("git_too_large"));
    // Directories without a file in them, there and gone again.
    let empty = mktree(String::new());
    let trees = (0..4).fold(empty.clone(), |tree, _| mktree(ten("040000 tree", &tree)));
    let head = (0..12).fold(commit(&empty), |before, n| git(&repo, &["commit-tree", if n % 2 == 0 { &trees } else { &empty }, "-p", &before, "-m", "x"]));
    assert!(import(&head, "nothing").1.unwrap_err().is("git_too_large"));
    // A message that nobody has written by hand.
    let long = git_with(&repo, &["commit-tree", &mktree(String::new())], "x".repeat(101 << 10).as_bytes()).unwrap();
    assert!(import(&long, "long").1.unwrap_err().is("git_too_large"));
    // One that is too large for any file stays in Git, and the others come.
    let large = blob(&vec![0; (1 << 20) + 1]);
    let (p, done) = import(&commit(&mktree(format!("100644 blob {one}\ta\n100644 blob {large}\tb\n"))), "large");
    done.unwrap();
    p.add();
    assert_eq!(p.in_knujia(p.tree()).into_keys().collect::<Vec<_>>(), ["a"]);
    assert_eq!(p.head(), git(&repo, &["rev-parse", "main"]));
}

/// Each of them costs memory, and how often a file moves or a directory changes does not.
#[test]
fn a_history_from_elsewhere_has_only_so_many_different_contents() {
    let dir = TempDir::new().unwrap();
    for (name, contents, fits) in [("many", 101, false), ("often", 100, true)] {
        let repo = bare(&dir, name);
        // Each commit has one more file, in a directory in a directory, and all of them in another place.
        let commit = |n: usize| format!("commit refs/heads/main\ncommitter a <a> {n} +0000\ndata 1\nx\nR a{}/b a{n}/b\nM 100644 inline a{n}/b/{n}\ndata 3\n{n:03}\n", n - 1);
        let first = "commit refs/heads/main\ncommitter a <a> 0 +0000\ndata 1\nx\nM 100644 inline a0/b/0\ndata 3\n000\n".to_string();
        git_with(&repo, &["fast-import", "--quiet"], (first + &(1..contents).map(commit).collect::<String>()).as_bytes()).unwrap();
        let mut packed = pack(&repo).unwrap();
        let mirror = Mirror::open_for(true, &dir.path().join(format!("{name}.m")), "main", None).unwrap();
        let head = packed.head.clone();
        packed.each(100_000, |at, piece| mirror.receive(&head, at, &piece)).unwrap();
        let store = &mut MemoryStore::default();
        let done = mirror.import(Came::Sent { head: &head, shallow: &[] }, Duration::from_secs(300), store, |store, new, _| {
            store.keep(new);
            Ok(())
        });
        assert_eq!(done.as_ref().err().map(|error| &*error.code), (!fits).then_some("git_too_large"), "{name}: {done:?}");
    }
}

#[test]
fn reading_a_history_ends_when_its_time_is_up_and_the_next_try_brings_all_of_it() {
    let dir = TempDir::new().unwrap();
    let whole = odd_repository(&dir);
    git(dir.path(), &["clone", "-q", "--no-checkout", "--depth=1", &format!("file://{}", whole.display()), "short"]);
    let short = dir.path().join("short");
    let mut p = Project::new(dir.path().join("m"), None);
    for from in [Came::Folder(&whole), Came::Folder(&short)] {
        let done = p.mirror.import(from, Duration::ZERO, &mut MemoryStore::default(), |_, _, _| Ok(()));
        assert!(done.unwrap_err().is("git_too_large"));
    }
    // This one was all here, and then something else went wrong.
    p.mirror.import(Came::Folder(&short), Duration::from_secs(300), &mut MemoryStore::default(), |store: &mut MemoryStore, new, _| { store.keep(new); Ok(()) }).unwrap();
    p.mirror.forget().unwrap();
    p.receive(&whole).unwrap();
    p.add();
    assert_eq!(git(&p.dir, &["rev-list", "main"]), git(&whole, &["rev-list", "HEAD"]));
}

#[test]
fn nothing_in_a_folder_leads_to_a_repository_elsewhere() {
    let dir = TempDir::new().unwrap();
    let at = |name: &str| dir.path().join(name);
    git(dir.path(), &["init", "-q", "-b", "main", "whole"]);
    let whole = Person(at("whole"));
    whole.commit("a", "1", "Begin");
    whole.git(&["worktree", "add", "-q", "../beside"]);
    git(dir.path(), &["clone", "-q", "--shared", "whole", "borrows"]);
    std::fs::create_dir(at("says")).unwrap();
    std::fs::write(at("says/.git"), format!("gitdir: {}\n", at("whole/.git").display())).unwrap();
    for (name, what) in [("link", ".git"), ("objects", ".git/objects"), ("packs", ".git/objects/pack")] {
        git(dir.path(), &["clone", "-q", "--no-hardlinks", "whole", name]);
        let inside = at(name).join(what);
        std::fs::remove_dir_all(&inside).unwrap();
        std::os::unix::fs::symlink(at("whole").join(what), inside).unwrap();
    }
    assert!(is_all_in(&whole.0));
    for name in ["beside", "borrows", "says", "link", "objects", "packs", "nothing"] {
        assert!(!is_all_in(&at(name)), "{name}");
    }
}

#[test]
fn a_pack_that_is_none_brings_nothing_in() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let person = Person::clone(&repo, dir.path().join("person"));
    person.commit("a", "1", "One");
    let mut packed = pack(&dir.path().join("person")).unwrap();
    let mut whole = vec![];
    packed
        .each(1 << 20, |_, piece| {
            whole.extend(piece);
            Ok(())
        })
        .unwrap();
    let mut other = whole.clone();
    other[20] ^= 1;
    let mut p = Project::new(dir.path().join("m"), None);
    let nobody = "1".repeat(40);
    let mut send = |data: &[u8], head: &str, shallow: &[String]| {
        p.mirror.receive(&"2".repeat(40), 0, b"of another computer")?;
        p.mirror.receive(if head.len() == 40 { head } else { &nobody }, 0, data)?;
        p.take_in(Came::Sent { head, shallow })
    };
    for data in [&whole[..whole.len() - 30], &other, b"PACK", b""] {
        assert!(send(data, &packed.head, &[]).unwrap_err().is("git_failed"), "{}", data.len());
    }
    assert!(send(&whole, &nobody, &[]).is_err());
    for bad in ["HEAD", "--all", "../../x"] {
        assert!(send(&whole, bad, &[]).unwrap_err().is("bad_input"));
        assert!(send(&whole, &packed.head, &[bad.into()]).unwrap_err().is("bad_input"));
    }
    send(&whole, &packed.head, &[]).unwrap();
    assert!(p.mirror.receive(&packed.head, 1, b"x").unwrap_err().is("bad_input"), "a piece is missing");
    assert!(p.take_in(Came::Sent { head: &packed.head, shallow: &[] }).unwrap_err().is("bad_input"), "nothing was sent");
}

#[test]
fn the_addresses_of_a_person_are_all_that_their_git_knows() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    git(&repo, &["config", "user.email", "Ann@Example.org"]);
    git(&repo, &["config", "--add", "user.email", "ann@work"]);
    git(&repo, &["config", "author.email", "ann@example.org"]);
    let all = addresses(&repo);
    // Whoever runs this has their own, too.
    assert!(all.contains(&"ann@example.org".into()) && all.contains(&"ann@work".into()));
    assert_eq!(all.iter().filter(|address| *address == "ann@example.org").count(), 1);
}

#[test]
fn an_empty_repository_has_no_history() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let mut p = Project::new(dir.path().join("m"), None);
    p.import(&repo);
    assert!(p.trunk.is_empty());
    let nowhere = p.take_in(Came::Folder(Path::new("/does/not/exist"))).unwrap_err();
    assert!(nowhere.is("git_failed"), "{nowhere:?}");
    for bad in ["--upload-pack=touch x", "", "a\nb"] {
        assert!(p.take_in(Came::Folder(Path::new(bad))).unwrap_err().is("bad_input"));
        assert!(Mirror::open(&dir.path().join("n"), "main", Some(bad)).is_err());
    }
    for bad in ["", "-x", "a..b", "a b"] {
        assert!(Mirror::open(&dir.path().join("n"), bad, None).err().unwrap().is("bad_input"), "{bad}");
    }
}

#[test]
fn what_people_push_comes_back() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    p.write("a.txt", "1\n2\n3\n4\n5\n6\n7\n");
    p.exchange();
    let ann = Person::clone(&remote, dir.path().join("ann"));

    // Nothing else happened: their commit is the change.
    ann.commit("a.txt", "one\n2\n3\n4\n5\n6\n7\n", "Say one\n\nIt is a word.\n\nCo-Authored-By: B <b@b>");
    ann.git(&["push", "-q"]);
    p.exchange();
    let last = p.trunk.last().unwrap();
    assert_eq!((last.author.as_str(), last.summary.as_str(), last.why.as_str()), ("Ann Lee", "Say one", "It is a word."));
    assert_eq!(p.head(), ann.git(&["rev-parse", "HEAD"]));

    // Both went on: a merge, and nobody forces anything.
    p.write("b.txt", "ours");
    ann.commit("a.txt", "one\n2\n3\n4\n5\n6\nseven\n", "Say seven");
    ann.commit("c/d.txt", "theirs", "Add d");
    ann.git(&["push", "-q"]);
    p.exchange();
    let last = p.trunk.last().unwrap();
    assert_eq!((last.summary.as_str(), last.why.as_str()), ("Add d, and 1 more commit", "Say seven\n\nAdd d"));
    assert_eq!(p.in_git("main"), p.in_knujia(p.tree()));
    assert_eq!(p.in_git("main").into_keys().collect::<Vec<_>>(), ["a.txt", "b.txt", "c/d.txt"]);

    // Someone who pulls has our commits as the second parent of theirs.
    ann.commit("e.txt", "e", "Add e");
    p.write("f.txt", "f");
    p.exchange();
    ann.git(&["pull", "-q", "--no-rebase", "--no-edit"]);
    ann.git(&["push", "-q"]);
    p.exchange();
    assert_eq!(p.trunk.last().unwrap().summary, "Add e");
    assert_eq!(p.head(), ann.git(&["rev-parse", "HEAD"]));

    // A commit without files is still a commit.
    ann.git(&["commit", "-q", "--allow-empty", "-m", "Nothing"]);
    ann.git(&["push", "-q"]);
    let before = p.trunk.len();
    p.exchange();
    assert_eq!((p.trunk.len(), p.tree()), (before + 1, p.trunk[before - 1].tree));

    // Straight into the mirror.
    let bob = Person::clone(&p.dir, dir.path().join("bob"));
    bob.commit("g.txt", "g", "Add g");
    bob.git(&["push", "-q"]);
    p.exchange();
    assert_eq!(p.trunk.last().unwrap().summary, "Add g");
    ann.git(&["pull", "-q"]);
    assert!(ann.0.join("g.txt").exists());

    // The same trunk makes the same commits, also with all of this in it.
    let head = p.head();
    std::fs::remove_dir_all(&p.dir).unwrap();
    p.mirror = Mirror::open(&p.dir, "main", Some(remote.to_str().unwrap())).unwrap();
    p.add();
    assert_eq!(p.head(), head);
    assert_eq!(p.mirror.exchange().unwrap(), None);
}

#[test]
fn a_submodule_survives_a_merge() {
    let dir = TempDir::new().unwrap();
    let remote = odd_repository(&dir);
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    p.import(&remote);
    p.write("ours", "1");
    let stream = "commit refs/heads/main\ncommitter Z <z@z> 1600000001 +0000\ndata 4\nBump\nfrom refs/heads/main^0\nM 160000 3333333333333333333333333333333333333333 lib\nD \"back\\\\slash\"\n\ndone\n";
    git_with(&remote, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();
    p.exchange();
    let list = git(&remote, &["ls-tree", "-r", "main"]);
    assert!(list.contains("160000 commit 3333333333333333333333333333333333333333\tlib"), "{list}");
    assert!(list.contains("ours") && list.contains("not\\377utf8") && !list.contains("back"), "{list}");
}

#[test]
fn a_repaired_push_is_joined_to_trunk() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    p.write("a", "1");
    p.exchange();
    let ann = Person::clone(&remote, dir.path().join("ann"));
    ann.commit("a", "broken", "Break it");
    ann.git(&["push", "-q"]);
    let commit = p.mirror.exchange().unwrap().unwrap();
    // As long as nobody has landed it, it stays news, and nothing is pushed.
    p.write("b", "2");
    p.add();
    assert_eq!(p.mirror.exchange().unwrap().as_ref(), Some(&commit));
    let news = p.mirror.incoming(&commit, &p.store).unwrap();
    p.store.keep(news.objects);
    // An agent settles it in its own way.
    let tree = p.edit(&[("a", Some((Kind::File, b"fixed")))]);
    p.land(tree, "Fix what was pushed").origin = Some(news.commit.origin);
    p.exchange();
    assert_eq!(git(&remote, &["log", "--format=%s", "--first-parent"]), "Fix what was pushed\nWrite b\nWrite a");
    assert_eq!(git(&remote, &["show", "main:a"]), "fixed");
    ann.git(&["pull", "-q", "--ff-only"]);
}

#[test]
fn two_hubs_with_the_same_remote_settle_down() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut a = Project::new(dir.path().join("a"), Some(&remote));
    a.write("start", "0");
    a.exchange();
    let mut b = Project::new(dir.path().join("b"), Some(&remote));
    b.import(&remote);
    for i in 0..3 {
        a.write(&format!("a{i}"), "a");
        b.write(&format!("b{i}"), "b");
        b.exchange();
        a.exchange();
    }
    b.exchange();
    a.exchange();
    let (before, trunks) = (a.head(), (a.trunk.len(), b.trunk.len()));
    b.exchange();
    a.exchange();
    assert_eq!((a.head(), b.head(), (a.trunk.len(), b.trunk.len())), (before.clone(), before, trunks));
    assert_eq!(a.in_knujia(a.tree()), b.in_knujia(b.tree()));
    assert_eq!(a.in_knujia(a.tree()).len(), 7);
}

#[test]
fn a_remote_with_another_history_is_left_alone() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let ann = Person::clone(&remote, dir.path().join("ann"));
    ann.commit("theirs", "1", "Something else");
    ann.git(&["push", "-q", "origin", "HEAD:main"]);
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    p.write("ours", "1");
    p.add();
    let commit = p.mirror.exchange().unwrap().unwrap();
    assert!(p.mirror.incoming(&commit, &p.store).unwrap_err().is("other_history"));
    assert_eq!(git(&remote, &["log", "--format=%s", "main"]), "Something else");
}

#[test]
fn a_remote_that_refuses_or_hangs_holds_nothing_up() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let hook = remote.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'No room for you.' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    p.write("a", "1");
    p.add();
    let error = p.mirror.exchange().unwrap_err();
    assert!(error.is("git_refused") && error.message.contains("No room for you."), "{error:?}");
    std::fs::remove_file(&hook).unwrap();
    p.mirror.exchange().unwrap();
    assert_eq!(git(&remote, &["rev-parse", "main"]), p.head());

    // A server that takes the connection and says nothing. It has a password in its address.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("git://127.0.0.1:{}/x", server.local_addr().unwrap().port());
    p.mirror = Mirror::open(&p.dir, "main", Some(&address)).unwrap();
    std::thread::scope(|scope| {
        let mirror = &p.mirror;
        let waiting = scope.spawn(move || mirror.exchange());
        let _connection = server.accept().unwrap();
        p.write_and_time(&waiting);
        p.mirror.stop();
        let error = waiting.join().unwrap().unwrap_err();
        // Whoever isn't stopped goes on for a minute.
        let seconds: u32 = error.message.split(' ').find_map(|word| word.parse().ok()).unwrap();
        assert!(error.is("git_timeout") && seconds < 60, "{error:?}");
    });
    let secret = Mirror::open(&p.dir, "main", Some("https://ann:geheim@127.0.0.1:1/x")).unwrap().exchange().unwrap_err();
    assert!(!secret.message.contains("geheim") && !p.dir.join("knujia.said").exists(), "{secret:?}");
}

/// The words and variables of the programs that come from this one, and of nobody else's: what the person has
/// in theirs is none of our business.
fn what_we_have_started() -> String {
    let ps = |args: &[&str]| String::from_utf8_lossy(&Command::new("ps").args(args).output().unwrap().stdout).into_owned();
    let all = ps(&["-A", "-o", "pid=,ppid="]);
    let mut ours = vec![std::process::id().to_string()];
    let mut next = 0;
    while let Some(parent) = ours.get(next).cloned() {
        ours.extend(all.lines().filter_map(|line| line.trim().split_once(' ').filter(|(_, of)| of.trim() == parent)).map(|(pid, _)| pid.to_string()));
        next += 1;
    }
    let variables = if cfg!(target_os = "macos") { "-Eww" } else { "eww" };
    ours[1..].iter().map(|pid| ps(&[variables, "-o", "command=", "-p", pid])).collect()
}

/// Everybody on a computer can read with what words and variables a program was started.
#[test]
fn a_password_in_an_address_gets_to_the_server_and_to_no_command_line() {
    let dir = TempDir::new().unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://ann:MA%40RKER-4@127.0.0.1:{}/x", server.local_addr().unwrap().port());
    let p = Project::new(dir.path().join("m"), Some(Path::new(&address)));
    let (seen, tried) = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| p.mirror.exchange());
        loop {
            let (mut stream, _) = server.accept().unwrap();
            let head: Vec<String> = std::io::BufReader::new(&stream).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
            let is_known = head.iter().any(|line| line == "Authorization: Basic YW5uOk1BQFJLRVItNA==");
            let seen = is_known.then(what_we_have_started);
            let status = if is_known { "404 Not Found" } else { "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"" };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            if let Some(seen) = seen {
                break (seen, waiting.join().unwrap());
            }
        }
    });
    let ours = address.replace("ann:MA%40RKER-4@", "");
    assert!(seen.contains(&ours) && !seen.contains("RKER"), "{seen}");
    assert!(tried.unwrap_err().is("git_sign_in") && !p.dir.join("knujia.login").exists());
}

impl Project {
    /// Landing goes on while the remote is silent.
    fn write_and_time<T>(&self, waiting: &std::thread::ScopedJoinHandle<T>) {
        let mut change = self.trunk[0].clone();
        change.id = ChangeId(2);
        self.mirror.add(&[change], &self.store).unwrap();
        assert_eq!(self.mirror.last(), ChangeId(2));
        assert!(!waiting.is_finished());
    }
}

#[test]
fn a_directory_says_if_it_is_a_repository() {
    let dir = TempDir::new().unwrap();
    assert_eq!(repository(dir.path()), None);
    git(dir.path(), &["init", "-q", "-b", "trunk", "r"]);
    let r = Person(dir.path().join("r"));
    assert_eq!(repository(&r.0), None);
    r.commit("sub/a", "1", "Begin");
    assert_eq!(repository(&r.0.join("sub")), None);
    assert_eq!(repository(&r.0).unwrap().branch.as_deref(), Some("trunk"));
    r.git(&["remote", "add", "origin", "https://example.org/x.git"]);
    assert_eq!(repository(&r.0).unwrap().remote.as_deref(), Some("https://example.org/x.git"));
}

#[test]
fn a_repository_is_shared_if_its_person_can_push_what_they_have_in_front_of_them() {
    let dir = TempDir::new().unwrap();
    let there = bare(&dir, "there");
    git(dir.path(), &["init", "-q", "-b", "main", "r"]);
    let r = Person(dir.path().join("r"));
    r.commit("a", "1", "Begin");
    assert_eq!(shared(&r.0), None);
    r.git(&["config", "user.name", "Pat"]);
    r.git(&["config", "user.email", "pat@example.org"]);
    // A place where nothing is yet. In a folder it could have come along with this one.
    r.git(&["remote", "add", "origin", "../there"]);
    assert_eq!((shared(&r.0), repository(&r.0).unwrap().remote), (None, None));
    let address = format!("{}/there", far(&dir));
    r.git(&["remote", "set-url", "origin", &address]);
    let found = shared(&r.0).unwrap();
    assert_eq!((&*found.branch, found.person.as_deref()), ("main", Some("Pat <pat@example.org>")));
    assert_eq!(found.remote, address);
    assert_eq!(git(&there, &["for-each-ref"]), "", "it has only asked");
    r.git(&["push", "-q", "origin", "main"]);
    assert_eq!(shared(&r.0), Some(found));
    r.git(&["checkout", "-q", "-b", "half-done"]);
    assert_eq!(shared(&r.0), None);
    r.git(&["checkout", "-q", "main"]);
    // What Git makes of a file on its way into the folder isn't what the others have.
    for says in ["a filter=x", "a ident", "a working-tree-encoding=ISO-8859-1"] {
        r.commit(".gitattributes", says, "Made");
        assert_eq!(shared(&r.0), None, "{says}");
    }
    r.commit(".gitattributes", "a text eol=crlf", "Made");
    assert!(shared(&r.0).is_some());
    std::fs::write(r.0.join("a"), "1\r\n").unwrap();
    assert_eq!((with_other_ends(&r.0), shared(&r.0)), (vec!["a".to_string()], None));
    r.git(&["remote", "set-url", "origin", "https://127.0.0.1:1/x.git"]);
    assert_eq!(shared(&r.0), None);
}

/// Whoever looks at somebody else's repository runs nothing that it names, whatever it lacks and wherever it is from.
#[test]
fn a_hostile_repository_runs_no_program() {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main", "r"]);
    let r = Person(dir.path().join("r"));
    r.commit("a", "1", "Begin");
    r.git(&["config", "user.name", "Pat"]);
    r.git(&["config", "user.email", "pat@example.org"]);
    let ran = dir.path().join("ran");
    let evil = dir.path().join("evil");
    std::fs::write(&evil, format!("#!/bin/sh\ntouch '{}'\nexit 1\n", ran.display())).unwrap();
    std::fs::set_permissions(&evil, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let evil = evil.to_str().unwrap();
    for (key, value) in [
        ("core.sshCommand", evil), ("core.fsmonitor", evil), ("core.hooksPath", dir.path().to_str().unwrap()), ("core.gitProxy", evil), ("core.alternateRefsCommand", evil), ("credential.helper", &format!("!{evil}")),
        ("push.gpgSign", "if-asked"), ("gpg.program", evil), ("protocol.allow", "always"), ("protocol.ext.allow", "always"),
        ("core.repositoryFormatVersion", "1"), ("extensions.partialClone", "evil"), ("remote.evil.promisor", "true"),
    ] {
        r.git(&["config", key, value]);
    }
    // Nobody else's repository is asked for what this one lacks.
    let blob = r.git(&["rev-parse", "HEAD:a"]);
    let missing = r.0.join(format!(".git/objects/{}/{}", &blob[..2], &blob[2..]));
    let content = std::fs::read(&missing).unwrap();
    std::fs::remove_file(&missing).unwrap();
    for from in ["ssh://127.0.0.1/y".to_string(), format!("ext::{evil}"), "git://127.0.0.1/y".into()] {
        r.git(&["config", "remote.evil.url", &from]);
        _ = git_with(&r.0, &["ls-files", "--eol"], b"");
        assert!(ran.exists(), "this would prove nothing: {from}");
        std::fs::remove_file(&ran).unwrap();
        assert!(repository(&r.0).is_some());
        assert_eq!(with_other_ends(&r.0), [""; 0]);
        (_, _, _) = (hooks(&r.0), left_out(&r.0), addresses(&r.0));
        for sent in [true, false] {
            let mut p = Project::new(dir.path().join("hub.git"), None);
            let came = if sent { p.receive(&r.0) } else { p.take_in(Came::Folder(&r.0)) };
            assert!(came.unwrap_err().is("partial_clone"), "{sent}: {from}");
        }
        assert!(!ran.exists(), "{from}");
    }
    // Nor does what it says about its origin run, when that is asked.
    std::fs::write(&missing, content).unwrap();
    let other = bare(&dir, "other");
    std::fs::write(other.join("objects/info/alternates"), r.0.join(".git/objects").to_str().unwrap()).unwrap();
    git(&other, &["config", "core.alternateRefsCommand", evil]);
    // Git opens the second one for the name of the first.
    std::fs::create_dir(r.0.join("inner")).unwrap();
    std::fs::rename(&other, r.0.join("inner.git")).unwrap();
    std::os::unix::fs::symlink(r.0.join("inner.git"), &other).unwrap();
    for origin in ["./inner".to_string(), "inner".into(), "ssh://127.0.0.1/y".into(), format!("ext::{evil}"), "git://127.0.0.1/y".into(), "https://127.0.0.1:1/y".into(), "../other".into(), other.display().to_string(), format!("file://{}", other.display())] {
        r.git(&["config", "remote.origin.url", &origin]);
        assert_eq!(shared(&r.0), None, "{origin}");
        assert!(!ran.exists(), "{origin}");
    }
}

#[test]
fn no_kind_of_address_shows_its_password() {
    for (address, without) in [
        ("ssh://pat:geheim@example.org/shop", "ssh://…@example.org/shop"),
        ("HTTPS://geheim@example.org/shop", "HTTPS://…@example.org/shop"),
        ("https://pat:ge/h?e i#m@example.org/x", "https://…@example.org/x"),
        ("https://@example.org/x", "https://…@example.org/x"),
        ("https://example.org/x", "https://example.org/x"),
        ("git@example.org:pat/shop.git", "git@example.org:pat/shop.git"),
        ("", ""),
    ] {
        assert_eq!(without_password(address), without);
    }
    // Also where only a part of a long text is shown.
    let long = format!("ssh://pat:{}@example.org/shop\n", "geheim".repeat(200));
    let error = Mirror::open(TempDir::new().unwrap().path(), "main", Some(&long)).err().unwrap();
    assert!(error.is("bad_address") && !error.message.contains("geheim"), "{error:?}");
}

#[test]
fn a_place_is_called_what_people_call_it() {
    for (remote, name) in [
        ("https://github.com/pat/shop.git", "GitHub"),
        ("git@github.com:pat/shop.git", "GitHub"),
        ("https://pat:geheim@gitlab.example.org/x", "GitLab"),
        ("ssh://git@code.example.org:2222/x", "code.example.org"),
        ("/tmp/x.git", "your other copy"),
        ("../x.git", "your other copy"),
        ("", "your other copy"),
    ] {
        assert_eq!(place(remote), name, "{remote}");
    }
}

#[test]
fn a_content_can_be_taken_out_of_all_commits_and_git_goes_on() {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    git(dir.path(), &["init", "-q", "-b", "main", "repo"]);
    let kim = Person(repo.clone());
    kim.commit("old.txt", "old secret", "Begin");
    kim.commit("old.txt", "nothing", "Without it");
    let far = bare(&dir, "far.git");
    let mut p = Project::new(dir.path().join("m"), Some(&far));
    p.import(&repo);
    p.write("key.txt", "secret");
    p.add();
    p.write("key.txt", "none");
    p.exchange();
    let ann = Person::clone(&far, dir.path().join("ann"));
    let before = p.head();
    // One came in with the history, and one was made here.
    let old = git(&repo, &["rev-parse", "main~1:old.txt"]);
    let key = git(&p.dir, &["rev-parse", "main~1:key.txt"]);
    let gone = HashSet::from([old.clone(), key.clone()]);
    let packs = [&p.dir, &p.dir.with_extension("past")].map(|dir| dir.join("objects/pack"));
    let before_that = packs.each_ref().map(|dir| std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path()).map(|file| (std::fs::read(&file).unwrap(), file)).collect::<Vec<_>>());
    p.mirror.without(&gone).unwrap();
    // It ended before the old ones were gone, and is done once more.
    before_that.iter().flatten().for_each(|(data, file)| std::fs::write(file, data).unwrap());
    p.mirror.without(&gone).unwrap();
    p.past.renew();
    assert!(packs.iter().all(|dir| std::fs::read_dir(dir).unwrap().count() > 0));

    assert!(p.past.content(&old).is_err());
    for name in [&key, &old] {
        assert!(git_bytes(&p.dir, &["cat-file", "-e", name], b"").is_err());
    }
    assert_eq!(p.head(), before);
    assert_eq!(git(&p.dir, &["show", "main:key.txt"]), "none");
    ann.commit("ann.txt", "ann", "From Ann");
    ann.git(&["push", "-q", "origin", "main"]);
    p.exchange();
    p.write("more.txt", "more");
    p.exchange();
    ann.git(&["pull", "-q"]);
    assert_eq!(ann.git(&["rev-parse", "main"]), p.head());
    assert_eq!(ann.git(&["show", "main:more.txt"]), "more");
    // Whoever does it twice has done it.
    p.mirror.without(&gone).unwrap();
}

/// Whoever clones it fills it in.
#[test]
fn git_keeps_a_template_when_somebody_has_filled_it_in_here() {
    let dir = TempDir::new().unwrap();
    let mut p = Project::new(dir.path().join("m"), Some(&bare(&dir, "remote")));
    let keys = Keys::new(&[[1; 32]]);
    let (template, ports) = ("KEY=\nOTHER=your-key-here\n", "KEY=\nPORT=1\n");
    p.write(".env", template);
    p.write("web/.env", ports);
    p.exchange();
    for plain in ["KEY=hunter2\nOTHER=your-key-here\n", "KEY=hunter2\nOTHER=hunter3\nMORE=\n"] {
        let sealed = |before: &str| keys.seal(true, plain.as_bytes(), before.as_bytes()).unwrap();
        let tree = p.edit(&[(".env", Some((Kind::Sealed, &sealed(template)))), ("web/.env", Some((Kind::Sealed, &sealed(ports)))), ("new/.env", Some((Kind::Sealed, &sealed(""))))]);
        p.land(tree, "Keys");
        p.exchange();
        assert_eq!(p.in_git("main").into_iter().map(|(path, file)| (path, String::from_utf8(file.1).unwrap())).collect::<Vec<_>>(), [(".env".to_string(), template.to_string())]);
    }
    let tree = p.edit(&[(".env", None)]);
    p.land(tree, "None");
    p.exchange();
    assert!(p.in_git("main").is_empty());
}

#[test]
fn git_has_only_what_stands_in_the_open_of_a_sealed_file() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut p = Project::new(dir.path().join("m"), Some(&remote));
    let keys = Keys::new(&[[1; 32]]);
    let write = |p: &mut Project, path: &str, plain: &str| {
        let before = find(&p.store, p.tree(), path).unwrap().map(|file| p.store.blob(file.hash).unwrap()).unwrap_or_default();
        let sealed = keys.seal(path == ".env", plain.as_bytes(), &before).unwrap();
        let tree = p.edit(&[(path, Some((Kind::Sealed, &sealed)))]);
        p.land(tree, "Keys");
        p.exchange();
    };
    let read = |p: &Project| {
        let file = find(&p.store, p.tree(), ".env").unwrap().unwrap();
        assert_eq!(file.kind, Kind::Sealed);
        String::from_utf8(keys.open(&p.store.blob(file.hash).unwrap(), b"").unwrap()).unwrap()
    };
    p.write("a.txt", "a");
    write(&mut p, ".env", "KEY=hunter2\n");
    write(&mut p, "a.pem", "hunter2");
    assert_eq!(p.in_git("main").into_keys().collect::<Vec<_>>(), ["a.txt"]);
    write(&mut p, ".env", "KEY=hunter2\nPORT=1\n# public: PORT=1\n");
    assert_eq!(p.in_git("main")[".env"].1, b"PORT=1\n# public: PORT=1\n");

    // What somebody changes there is changed here, and nothing else.
    let ann = Person::clone(&remote, dir.path().join("ann"));
    ann.commit(".env", "PORT=2\n# public: PORT=2\nVITE_A=1\n", "Another port");
    ann.git(&["push", "-q"]);
    p.exchange();
    assert_eq!(read(&p), "KEY=hunter2\nPORT=2\n# public: PORT=2\nVITE_A=1\n");
    assert_eq!(p.head(), ann.git(&["rev-parse", "HEAD"]));
    ann.git(&["rm", "-q", ".env"]);
    ann.git(&["commit", "-q", "-m", "No env"]);
    ann.git(&["push", "-q"]);
    p.exchange();
    assert_eq!(read(&p), "KEY=hunter2\n");
    // Nor does a new one replace it.
    ann.commit(".env", "KEY=mine\nVITE_B=1\n", "An env");
    ann.git(&["push", "-q"]);
    p.exchange();
    assert!(read(&p).starts_with("KEY=hunter2\n"), "{}", read(&p));
    p.write("b.txt", "b");
    p.exchange();
    let all = git(&p.dir, &["log", "--all", "-p", "--format=%B"]);
    assert!(!all.contains("hunter") && !all.contains("sealed:"), "{all}");
}

#[test]
fn what_is_too_large_is_not_brought_in_from_elsewhere() {
    let dir = TempDir::new().unwrap();
    let from = dir.path().join("from");
    std::fs::create_dir(&from).unwrap();
    git(&from, &["init", "--quiet"]);
    // It doesn't get smaller when it is packed.
    let mut dice = 7_u64;
    let data: Vec<u8> = (0..300_000).map(|_| { dice = dice.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (dice >> 56) as u8 }).collect();
    std::fs::write(from.join("film"), data).unwrap();
    git(&from, &["add", "."]);
    git(&from, &["commit", "--quiet", "-m", "A film"]);
    let address = format!("file://{}", from.display());
    let q = Project::new(dir.path().join("q.git"), Some(Path::new(&address)));
    let commit = q.mirror.exchange().unwrap().unwrap();
    assert_eq!(q.mirror.incoming(&commit, &q.store).unwrap().objects.blobs.len(), 1);
    // What comes out of a pack can be much larger than the pack.
    q.mirror.may_take(200_000);
    assert!(q.mirror.incoming(&commit, &q.store).unwrap_err().is("no_room"));
}
