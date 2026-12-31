//! Against real repositories, with the `git` that is installed.

use knujia_core::ids::{ChangeId, TaskId};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, NewObjects, Source, Tree, walk};
use knujia_core::Hash;
use knujia_git::{Change, Commit, Mirror, Past, place, repository, shared, with_other_ends, without_password};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use tempfile::TempDir;

fn git_bytes(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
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

fn git_with(dir: &Path, args: &[&str], input: &[u8]) -> Result<String, String> {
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
        let (mut commits, mut in_git) = (vec![], vec![]);
        self.mirror
            .import(from.to_str().unwrap(), &mut self.store, |store: &mut MemoryStore, mut new: NewObjects, commit| {
                in_git.extend(std::mem::take(&mut new.in_git));
                store.keep(new);
                commits.extend(commit);
                Ok(())
            })
            .unwrap();
        for (hash, (size, name)) in in_git {
            let data = self.past.content(&name).unwrap();
            assert_eq!((Hash::of(&data), data.len()), (hash, size));
            self.store.0.blobs.insert(hash, data.into());
        }
        commits.into_iter().for_each(|c| self.land_commit(c.tree, c));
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
        // Nothing of ours needs the place that it came from.
        std::fs::remove_dir_all(&p.dir).unwrap();
        p.mirror = Mirror::open(&p.dir, "main", None).unwrap();
        p.add();
        git(&p.dir, &["fsck", "--full"]);
        assert!(!p.dir.join("objects/info/alternates").exists());
    }
}

#[test]
fn an_empty_repository_has_no_history() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let mut p = Project::new(dir.path().join("m"), None);
    p.import(&repo);
    assert!(p.trunk.is_empty());
    let nowhere = p.mirror.import("/does/not/exist", &mut p.store, |_: &mut MemoryStore, _, _| Ok(())).unwrap_err();
    assert!(nowhere.is("git_failed"), "{nowhere:?}");
    for bad in ["--upload-pack=touch x", "", "a\nb"] {
        assert!(p.mirror.import(bad, &mut p.store, |_: &mut MemoryStore, _, _| Ok(())).unwrap_err().is("bad_address"));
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
    // An address that only holds from here, and a place where nothing is yet.
    r.git(&["remote", "add", "origin", "../there"]);
    let found = shared(&r.0).unwrap();
    assert_eq!((&*found.branch, found.person.as_deref()), ("main", Some("Pat <pat@example.org>")));
    assert_eq!(Path::new(&found.remote), there.canonicalize().unwrap());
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
