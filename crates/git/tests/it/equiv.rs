//! Equivalence and edge-case tests for Git tree diffing, commit-line walking, and mirror sync.

use crate::import::history;
use crate::objects::{RawChange, Trees, Until, main_line};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, NewObjects};
use knujia_core::Hash;
use knujia_git::{Came, Change, Commit, Mirror, Past};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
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
    git_with(dir, args, b"").unwrap_or_else(|e| panic!("git {args:?}: {e}"))
}

fn bare(dir: &TempDir, name: &str) -> std::path::PathBuf {
    git(dir.path(), &["init", "-q", "--bare", "-b", "main", name]);
    dir.path().join(name)
}

fn until_long() -> Until {
    Until::new(Duration::from_secs(300), &Arc::new(AtomicBool::new(false)))
}

/// Canonicalizes `Vec<RawChange>` into a map `path -> (mode, object)` so comparisons ignore traversal order.
fn as_change_map(changes: Vec<RawChange>) -> BTreeMap<Vec<u8>, (Option<String>, String)> {
    let mut map = BTreeMap::new();
    for c in changes {
        let prev = map.insert(c.path.clone(), (c.mode, c.object));
        assert!(prev.is_none(), "duplicate change path: {:?}", String::from_utf8_lossy(&c.path));
    }
    map
}

/// Reference diff using `git diff-tree -r --no-renames --raw --no-abbrev -z`.
fn git_diff_tree(repo: &Path, before: Option<&str>, after: &str) -> BTreeMap<Vec<u8>, (Option<String>, String)> {
    let empty = git_with(repo, &["mktree"], b"").unwrap();
    let before = before.unwrap_or(&empty);
    let raw = git_bytes(repo, &["diff-tree", "-r", "--no-renames", "--raw", "--no-abbrev", "-z", before, after], b"").unwrap();
    let mut out = BTreeMap::new();
    let mut parts = raw.split(|&b| b == 0);
    while let Some(meta) = parts.next() {
        if meta.is_empty() {
            continue;
        }
        let path = parts.next().unwrap().to_vec();
        let meta = std::str::from_utf8(meta).unwrap().strip_prefix(':').unwrap();
        let words: Vec<&str> = meta.split(' ').collect();
        let (new_mode, new_oid, status) = (words[1], words[3], words[4]);
        let value = if status == "D" { (None, String::new()) } else { (Some(new_mode.to_string()), new_oid.to_string()) };
        out.insert(path, value);
    }
    out
}

/// Every tricky Git tree sort-order transition (file <-> dir <-> submodule <-> exec <-> link, prefix collisions,
/// non-UTF8 names, large dirs, empty commits) must match `git diff-tree` identically.
#[test]
fn tree_diff_matches_git_diff_tree_on_tricky_names_and_transitions() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let who = "committer Ann <ann@example.org> 1700000000 +0000\n";
    let mut stream = String::from(
        "blob\nmark :1\ndata 2\n1\n\n\
         blob\nmark :2\ndata 2\n2\n\n\
         blob\nmark :3\ndata 2\n3\n\n",
    );
    // Commit 1: `foo` is a FILE surrounded by prefix neighbors `foo-bar`, `foo.txt`, `foo0`, plus 320 files in `big/`.
    stream.push_str(&format!(
        "commit refs/heads/main\nmark :10\n{who}data 2\nc1\n\
         M 100644 :1 foo\n\
         M 100644 :1 foo-bar\n\
         M 100644 :1 foo.txt\n\
         M 100644 :1 foo0\n\
         M 100644 :1 \"not\\377utf8\"\n\
         M 100644 :1 \"space name/a\"\n\
         M 160000 1111111111111111111111111111111111111111 sub\n"
    ));
    for i in 0..320 {
        stream.push_str(&format!("M 100644 :1 big/f{i:03}\n"));
    }
    stream.push('\n');

    // Commit 2: `foo` changes from FILE -> DIR (Git moves `foo` AFTER `foo-bar` and `foo.txt` in tree order!).
    // Also change first, middle, last entries in `big/`, delete one, add one, and flip `sub` (submodule -> dir).
    stream.push_str(&format!(
        "commit refs/heads/main\nmark :11\n{who}data 2\nc2\nfrom :10\n\
         D foo\n\
         M 100644 :2 foo/a\n\
         M 100755 :2 foo/b\n\
         D sub\n\
         M 100644 :2 sub/inner\n\
         M 100644 :2 big/f000\n\
         M 100644 :2 big/f160\n\
         M 100644 :2 big/f319\n\
         D big/f100\n\
         M 100644 :3 big/f999\n\n"
    ));

    // Commit 3: Empty commit (identical root tree).
    stream.push_str(&format!("commit refs/heads/main\nmark :12\n{who}data 2\nc3\nfrom :11\n\n"));

    // Commit 4: `foo` changes from DIR -> FILE again; `sub` changes from DIR -> SUBMODULE;
    // `foo-bar` changes mode only (100644 -> 100755 with same blob); `foo.txt` -> symlink (120000);
    // `not\377utf8` deleted.
    stream.push_str(&format!(
        "commit refs/heads/main\nmark :13\n{who}data 2\nc4\nfrom :12\n\
         D foo\n\
         M 100644 :3 foo\n\
         D sub\n\
         M 160000 2222222222222222222222222222222222222222 sub\n\
         M 100755 :1 foo-bar\n\
         M 120000 :1 foo.txt\n\
         D \"not\\377utf8\"\n\n"
    ));

    // Commit 5: `foo` changes from FILE -> SUBMODULE, `sub` changes from SUBMODULE -> FILE.
    stream.push_str(&format!(
        "commit refs/heads/main\nmark :14\n{who}data 2\nc5\nfrom :13\n\
         M 160000 3333333333333333333333333333333333333333 foo\n\
         M 100644 :1 sub\n\n"
    ));

    // Commit 6: Delete everything except one deeply nested file.
    stream.push_str(&format!(
        "commit refs/heads/main\nmark :15\n{who}data 2\nc6\nfrom :14\n\
         deleteall\n\
         M 100644 :1 a/b/c/d/e/f.txt\n\ndone\n"
    ));
    git_with(&repo, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();

    let head = git(&repo, &["rev-parse", "main"]);
    let until = until_long();
    let line = main_line(&repo, &head, None, 100, &until).unwrap();
    assert_eq!(line.len(), 6);

    let mut trees = Trees::open(&repo, &until).unwrap();
    let mut prev: Option<&str> = None;
    for (_, tree) in &line {
        let got = as_change_map(trees.compare(prev, Some(tree)).unwrap());
        let expected = git_diff_tree(&repo, prev, tree);
        assert_eq!(got, expected, "diff mismatch for {prev:?} -> {tree}");
        prev = Some(tree.as_str());
    }
    // Also test reverse transitions (every pair of trees in both directions), both individually and batched.
    let mut pairs = Vec::new();
    for (_, a) in &line {
        for (_, b) in &line {
            let got = as_change_map(trees.compare(Some(a), Some(b)).unwrap());
            let expected = git_diff_tree(&repo, Some(a), b);
            assert_eq!(got, expected, "pairwise diff mismatch for {a} -> {b}");
            pairs.push((Some(a.as_str()), Some(b.as_str())));
        }
    }
    let mut batched_trees = Trees::open(&repo, &until).unwrap();
    let batched = batched_trees.compare_many(&pairs, usize::MAX).unwrap();
    assert_eq!(batched.len(), pairs.len());
    for ((a, b), changes) in pairs.iter().zip(batched) {
        let got = as_change_map(changes);
        let expected = git_diff_tree(&repo, *a, b.unwrap());
        assert_eq!(got, expected, "batched diff mismatch for {a:?} -> {b:?}");
    }
}

/// Raw tree parsing handles historical modes, unsorted hand-made trees, and rejects malformed tree bytes cleanly.
#[test]
fn raw_tree_handles_old_modes_unsorted_and_malformed_objects() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let blob_hex = git_with(&repo, &["hash-object", "-w", "--stdin"], b"hello\n").unwrap();
    let blob_raw: Vec<u8> = (0..20).map(|i| u8::from_str_radix(&blob_hex[i * 2..i * 2 + 2], 16).unwrap()).collect();

    // Hand-craft a tree with unsorted entries and an old mode (100664 -> 100644).
    let mut unsorted = Vec::new();
    unsorted.extend_from_slice(b"100664 z.txt\0");
    unsorted.extend_from_slice(&blob_raw);
    unsorted.extend_from_slice(b"100644 a.txt\0");
    unsorted.extend_from_slice(&blob_raw);
    let unsorted_oid = git_with(&repo, &["hash-object", "-t", "tree", "-w", "--literally", "--stdin"], &unsorted).unwrap();

    let until = until_long();
    let mut trees = Trees::open(&repo, &until).unwrap();
    let changes = as_change_map(trees.compare(None, Some(&unsorted_oid)).unwrap());
    assert_eq!(
        changes,
        BTreeMap::from([
            (b"a.txt".to_vec(), (Some("100644".into()), blob_hex.clone())),
            (b"z.txt".to_vec(), (Some("100644".into()), blob_hex.clone())),
        ])
    );

    // Malformed tree objects must fail with `git_failed` and never panic.
    for bad in [b"100644 truncated\x00short".as_slice(), b"notoctal a.txt\x0012345678901234567890", b"nospace\x0012345678901234567890", b"100644 no_nul_at_all"] {
        let bad_oid = git_with(&repo, &["hash-object", "-t", "tree", "-w", "--literally", "--stdin"], bad).unwrap();
        let err = trees.compare(None, Some(&bad_oid)).unwrap_err();
        assert!(err.is("git_failed"), "expected git_failed for {bad:?}, got {err:?}");
    }
}

/// `Mirror::add` produces bit-for-bit identical commit SHAs whether called all at once or one change at a time.
#[test]
fn mirror_add_matches_one_by_one_bit_for_bit_across_all_patterns() {
    let dir = TempDir::new().unwrap();
    let source_repo = bare(&dir, "source");
    let mut stream = String::new();
    for i in 0..12 {
        let content = format!("file version {i}\n");
        stream.push_str(&format!(
            "commit refs/heads/main\n\
             committer Ann <ann@example.org> {} +0000\n\
             data {}\nOrigin {i}\n\
             M 100644 inline f{}.txt\n\
             data {}\n{content}\n\n",
            1_700_000_000 + i * 10,
            format!("Origin {i}").len(),
            i % 5,
            content.len(),
        ));
    }
    stream.push_str("done\n");
    git_with(&source_repo, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();

    // Import once to get real Origin commits and MemoryStore.
    let seed_mirror_dir = dir.path().join("seed");
    let seed_mirror = Mirror::open(&seed_mirror_dir, "main", None).unwrap();
    let mut store = MemoryStore::default();
    let mut imported: Vec<Commit> = vec![];
    let mut in_git = BTreeMap::new();
    seed_mirror
        .import(Came::Folder(&source_repo), Duration::from_secs(300), &mut store, |store: &mut MemoryStore, mut new: NewObjects, commit| {
            in_git.extend(std::mem::take(&mut new.in_git));
            store.keep(new);
            imported.extend(commit);
            Ok(())
        })
        .unwrap();
    let past = Past::of(&seed_mirror_dir);
    for (hash, (_, name)) in in_git {
        store.0.blobs.insert(hash, past.content(&name).unwrap().into());
    }
    assert_eq!(imported.len(), 12);

    let make_origin_change = |id: i64, c: &Commit, tree: Hash| Change {
        id: ChangeId(id),
        tree,
        author: c.author.clone(),
        person: true,
        on_behalf_of: None,
        model: String::new(),
        at: c.at,
        summary: c.summary.clone(),
        why: c.why.clone(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: Some(c.origin.clone()),
    };

    let mut edit = |base: Hash, path: &str, text: &[u8]| -> Hash {
        let mut draft = Draft::new(&store);
        let edits: Edits = BTreeMap::from([(path.to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text) }))]);
        let applied = draft.apply(base, &edits).unwrap();
        store.keep(draft.new);
        applied.tree
    };

    let local_tree = edit(*EMPTY_TREE, "local.txt", b"local\n");
    let local_change = |id: i64, tree: Hash, label: &str| Change {
        id: ChangeId(id),
        tree,
        author: "opus-1".into(),
        person: false,
        on_behalf_of: None,
        model: "claude-opus-5-6".into(),
        at: 1_700_005_000_000 + id * 1000,
        summary: label.into(),
        why: String::new(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: None,
    };

    // Pattern A: 12 pure origin commits.
    let pattern_a: Vec<Change> = imported.iter().enumerate().map(|(i, c)| make_origin_change(i as i64 + 1, c, c.tree)).collect();

    // Pattern B: 1 non-origin commit followed by 12 origin commits (all with origin.tree == change.tree!).
    let mut pattern_b = vec![local_change(1, local_tree, "Local first")];
    for (i, c) in imported.iter().enumerate() {
        pattern_b.push(make_origin_change(i as i64 + 2, c, c.tree));
    }

    // Pattern C: 1 non-origin commit, then alternating origin (both matching tree and repaired tree) and non-origin commits.
    let mut pattern_c = vec![local_change(1, local_tree, "Local 1")];
    let mut cur_tree = local_tree;
    let mut next_id = 2;
    for (i, c) in imported.iter().enumerate() {
        if i % 4 == 1 {
            // Repaired origin (origin.tree != change.tree).
            cur_tree = edit(c.tree, "local.txt", format!("merged {i}\n").as_bytes());
            pattern_c.push(make_origin_change(next_id, c, cur_tree));
        } else if i % 4 == 3 {
            // Interleaved non-origin.
            cur_tree = edit(cur_tree, "extra.txt", format!("extra {i}\n").as_bytes());
            pattern_c.push(local_change(next_id, cur_tree, &format!("Local {i}")));
            next_id += 1;
            pattern_c.push(make_origin_change(next_id, c, c.tree));
            cur_tree = c.tree;
        } else {
            pattern_c.push(make_origin_change(next_id, c, c.tree));
            cur_tree = c.tree;
        }
        next_id += 1;
    }

    let seed_past = seed_mirror_dir.with_extension("past");
    for (label, changes) in [("pure_origin", &pattern_a), ("one_local_then_origins", &pattern_b), ("mixed_repaired_and_local", &pattern_c)] {
        let copy_past = |name: &str| {
            let m_dir = dir.path().join(name);
            let p_dir = m_dir.with_extension("past");
            crate::past::take(&seed_past.join("objects"), &p_dir.join("objects"), true).unwrap();
            m_dir
        };

        let one_dir = copy_past(&format!("{label}_one"));
        let one = Mirror::open(&one_dir, "main", None).unwrap();
        for c in changes {
            one.add(std::slice::from_ref(c), &store).unwrap();
        }

        let all_dir = copy_past(&format!("{label}_all"));
        let all = Mirror::open(&all_dir, "main", None).unwrap();
        all.add(changes, &store).unwrap();

        let log_one = git(&one_dir, &["log", "--format=%H %P %T %s", "main"]);
        let log_all = git(&all_dir, &["log", "--format=%H %P %T %s", "main"]);
        assert_eq!(log_all, log_one, "commit graph mismatch for pattern {label}");
        git(&all_dir, &["fsck", "--strict"]);
    }
}

/// Rebuilding a mirror from remote when a non-origin commit is followed by an `origin` commit that descends
/// from it (via 1st parent, via 2-commit chain, and via 2nd parent of a merge) produces identical SHAs.
#[test]
fn mirror_add_rebuild_preserves_fast_forward_after_local_commits() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut store = MemoryStore::default();
    let edit = |store: &mut MemoryStore, base: Hash, path: &str, text: &[u8]| -> Hash {
        let mut draft = Draft::new(&*store);
        let edits: Edits = BTreeMap::from([(path.to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text) }))]);
        let applied = draft.apply(base, &edits).unwrap();
        store.keep(draft.new);
        applied.tree
    };

    let m1_dir = dir.path().join("m1");
    let m1 = Mirror::open(&m1_dir, "main", Some(remote.to_str().unwrap())).unwrap();
    let t1 = edit(&mut store, *EMPTY_TREE, "a.txt", b"1\n");
    let c1 = Change {
        id: ChangeId(1),
        tree: t1,
        author: "opus-1".into(),
        person: false,
        on_behalf_of: None,
        model: String::new(),
        at: 1_700_000_001_000,
        summary: "Local 1".into(),
        why: String::new(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: None,
    };
    m1.add(std::slice::from_ref(&c1), &store).unwrap();
    assert_eq!(m1.exchange().unwrap(), None);

    // Person clones remote, makes TWO commits on top of Local 1, pushes.
    let work = dir.path().join("work");
    git(dir.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    std::fs::write(work.join("p1.txt"), "p1\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "Person 1"]);
    std::fs::write(work.join("p2.txt"), "p2\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "Person 2"]);
    git(&work, &["push", "-q"]);

    let tip_commit = m1.exchange().unwrap().unwrap();
    let inc = m1.incoming(&tip_commit, &store).unwrap();
    store.keep(inc.objects);
    let c2 = Change {
        id: ChangeId(2),
        tree: inc.commit.tree,
        author: inc.commit.author.clone(),
        person: true,
        on_behalf_of: None,
        model: String::new(),
        at: inc.commit.at,
        summary: inc.commit.summary.clone(),
        why: inc.commit.why.clone(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: Some(inc.commit.origin),
    };
    m1.add(std::slice::from_ref(&c2), &store).unwrap();
    assert_eq!(m1.exchange().unwrap(), None);
    let expected_head = git(&m1_dir, &["rev-parse", "main"]);
    assert_eq!(expected_head, git(&work, &["rev-parse", "HEAD"]));

    // Rebuild from scratch in one single `add(&[c1, c2])` call!
    let m2_dir = dir.path().join("m2");
    let m2 = Mirror::open(&m2_dir, "main", Some(remote.to_str().unwrap())).unwrap();
    m2.add(&[c1.clone(), c2.clone()], &store).unwrap();
    assert_eq!(git(&m2_dir, &["rev-parse", "main"]), expected_head);
    assert_eq!(m2.exchange().unwrap(), None);

    // Also test a diverged merge followed by a remote commit descending from THAT merge!
    // Make a local commit `c3` AND a diverged push on remote, merge them (`c4`), push, then person commits `c5` on top.
    let t3 = edit(&mut store, c2.tree, "ours.txt", b"ours\n");
    let c3 = Change {
        id: ChangeId(3),
        tree: t3,
        author: "opus-1".into(),
        person: false,
        on_behalf_of: None,
        model: String::new(),
        at: 1_700_000_003_000,
        summary: "Local 3".into(),
        why: String::new(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: None,
    };
    m1.add(std::slice::from_ref(&c3), &store).unwrap();
    std::fs::write(work.join("p3.txt"), "p3\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "Person 3 diverged"]);
    git(&work, &["push", "-q"]);
    let diverged = m1.exchange().unwrap().unwrap();
    let inc_div = m1.incoming(&diverged, &store).unwrap();
    store.keep(inc_div.objects);
    // Land `c4` with exact same tree as `inc_div.commit.tree` (so `origin.tree == change.tree`, yet diverged from c3!).
    let c4 = Change {
        id: ChangeId(4),
        tree: inc_div.commit.tree,
        author: inc_div.commit.author.clone(),
        person: true,
        on_behalf_of: None,
        model: String::new(),
        at: inc_div.commit.at,
        summary: inc_div.commit.summary.clone(),
        why: inc_div.commit.why.clone(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: Some(inc_div.commit.origin),
    };
    m1.add(std::slice::from_ref(&c4), &store).unwrap();
    assert_eq!(m1.exchange().unwrap(), None);

    // Person pulls the merge commit created by `c4` and commits `c5` on top!
    git(&work, &["pull", "-q", "--ff-only"]);
    std::fs::write(work.join("p4.txt"), "p4\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "Person 4 on top of merge"]);
    git(&work, &["push", "-q"]);
    let on_top = m1.exchange().unwrap().unwrap();
    let inc_top = m1.incoming(&on_top, &store).unwrap();
    store.keep(inc_top.objects);
    let c5 = Change {
        id: ChangeId(5),
        tree: inc_top.commit.tree,
        author: inc_top.commit.author.clone(),
        person: true,
        on_behalf_of: None,
        model: String::new(),
        at: inc_top.commit.at,
        summary: inc_top.commit.summary.clone(),
        why: inc_top.commit.why.clone(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: Some(inc_top.commit.origin),
    };
    m1.add(std::slice::from_ref(&c5), &store).unwrap();
    assert_eq!(m1.exchange().unwrap(), None);
    let expected_final = git(&m1_dir, &["rev-parse", "main"]);
    assert_eq!(expected_final, git(&work, &["rev-parse", "HEAD"]));

    // Rebuilding ALL 5 changes at once must produce the exact same commit graph and final SHA!
    let m3_dir = dir.path().join("m3");
    let m3 = Mirror::open(&m3_dir, "main", Some(remote.to_str().unwrap())).unwrap();
    m3.add(&[c1, c2, c3, c4, c5], &store).unwrap();
    assert_eq!(git(&m3_dir, &["rev-parse", "main"]), expected_final);
    assert_eq!(git(&m3_dir, &["log", "--format=%H %P", "main"]), git(&m1_dir, &["log", "--format=%H %P", "main"]));
    assert_eq!(m3.exchange().unwrap(), None);
}

/// `Mirror::incoming` handles >100 commits, merges with second-parent tip, and skewed timestamps accurately.
#[test]
fn mirror_incoming_handles_long_branches_and_second_parent_merges() {
    let dir = TempDir::new().unwrap();
    let remote = bare(&dir, "remote");
    let mut store = MemoryStore::default();
    let m_dir = dir.path().join("m");
    let mirror = Mirror::open(&m_dir, "main", Some(remote.to_str().unwrap())).unwrap();

    // Seed remote with 10 base commits.
    let mut stream = String::new();
    for i in 0..10 {
        let ts = 1_700_000_000 + if i % 2 == 0 { i * 100 } else { i * 10 }; // mildly skewed
        stream.push_str(&format!(
            "commit refs/heads/main\ncommitter Ann <ann@example.org> {ts} +0000\ndata {}\nBase {i}\nM 100644 inline base.txt\ndata 2\n{i}\n\n",
            format!("Base {i}").len(),
        ));
    }
    stream.push_str("done\n");
    git_with(&remote, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();

    let mut imported = vec![];
    mirror
        .import(Came::Folder(&remote), Duration::from_secs(300), &mut store, |store: &mut MemoryStore, new, commit| {
            store.keep(new);
            imported.extend(commit);
            Ok(())
        })
        .unwrap();
    let changes: Vec<Change> = imported
        .iter()
        .enumerate()
        .map(|(i, c)| Change {
            id: ChangeId(i as i64 + 1),
            tree: c.tree,
            author: c.author.clone(),
            person: true,
            on_behalf_of: None,
            model: String::new(),
            at: c.at,
            summary: c.summary.clone(),
            why: c.why.clone(),
            ruled_out: String::new(),
            task: None,
            reviewers: vec![],
            origin: Some(c.origin.clone()),
        })
        .collect();
    mirror.add(&changes, &store).unwrap();
    assert_eq!(mirror.exchange().unwrap(), None);

    // Push 120 commits on top of main (exceeding the 100-commit cap in incoming!).
    let base_head = git(&remote, &["rev-parse", "main"]);
    let mut branch_stream = String::new();
    for i in 0..120 {
        let from = if i == 0 { format!("from {base_head}\n") } else { String::new() };
        let msg = format!("Feature {i}");
        branch_stream.push_str(&format!(
            "commit refs/heads/main\ncommitter Ann <ann@example.org> {} +0000\ndata {}\n{msg}\n{from}M 100644 inline feat.txt\ndata {}\n{i}\n\n",
            1_700_010_000 + i,
            msg.len(),
            format!("{i}\n").len(),
        ));
    }
    branch_stream.push_str("done\n");
    git_with(&remote, &["fast-import", "--quiet", "--done"], branch_stream.as_bytes()).unwrap();

    let pushed = mirror.exchange().unwrap().unwrap();
    let inc = mirror.incoming(&pushed, &store).unwrap();
    assert_eq!(inc.commit.summary, "Feature 119, and 99 more commits");
    assert!(inc.commit.why.starts_with("Feature 20\n\nFeature 21"));
    assert!(inc.commit.why.contains("Feature 119"));
    assert!(!inc.commit.why.contains("Feature 19\n"));

    // Calling `incoming` on a commit already reachable from `tip` (e.g., an already-merged PR)
    // still returns `Ok` using that commit's metadata instead of failing with `git_history_missing`.
    let already_in = mirror.incoming(&base_head, &store).unwrap();
    assert_eq!(already_in.commit.origin.commit, base_head);

    // Verify `history` directly on a shallow copy matches the last 5 commits.
    let shallow_repo = dir.path().join("shallow");
    git(dir.path(), &["clone", "-q", "--bare", "--no-local", "--depth=5", remote.to_str().unwrap(), shallow_repo.to_str().unwrap()]);
    let head = git(&shallow_repo, &["rev-parse", "HEAD"]);
    let mut s_store = MemoryStore::default();
    let mut s_commits = vec![];
    let arrived = history(&shallow_repo, &head, &until_long(), false, &mut s_store, |store: &mut MemoryStore, new, commit| {
        store.keep(new);
        s_commits.extend(commit);
        Ok(())
    })
    .unwrap();
    assert_eq!(s_commits.len(), 5);
    assert_eq!(s_commits.first().unwrap().summary, "Feature 115");
    assert_eq!(s_commits.last().unwrap().summary, "Feature 119");
    assert_eq!(arrived.same, 2);
    assert!(arrived.others.is_empty());

    // Verify `main_line` with Duration::ZERO returns `git_too_large` via `history`.
    let zero = Until::new(Duration::ZERO, &Arc::new(AtomicBool::new(false)));
    let err = history(&shallow_repo, &head, &zero, false, &mut MemoryStore::default(), |_, _, _| Ok(())).unwrap_err();
    assert!(err.is("git_too_large"), "{err:?}");
}

/// `main_line` matches first-parent walking with `merge-base --is-ancestor` on merges, second-parent
/// ancestors, criss-cross merges, skewed timestamps, shallow roots, limits, and missing commits.
#[test]
fn main_line_matches_reference_across_tricky_commit_graphs() {
    let dir = TempDir::new().unwrap();
    let repo = bare(&dir, "r");
    let stream = "\
        blob\nmark :1\ndata 2\n1\n\n\
        blob\nmark :2\ndata 2\n2\n\n\
        commit refs/heads/main\nmark :10\ncommitter A <a@a> 2000000000 +0000\ndata 2\nc0\nM 100644 :1 a\n\n\
        commit refs/heads/side\nmark :11\ncommitter A <a@a> 1500000000 +0000\ndata 2\ns1\nfrom :10\nM 100644 :2 s\n\n\
        commit refs/heads/main\nmark :12\ncommitter A <a@a> 1900000000 +0000\ndata 2\nc1\nfrom :10\nM 100644 :2 b\n\n\
        commit refs/heads/main\nmark :13\ncommitter A <a@a> 1000000000 +0000\ndata 2\nm1\nfrom :12\nmerge :11\nM 100644 :2 s\n\n\
        commit refs/heads/from_side\nmark :14\ncommitter A <a@a> 1800000000 +0000\ndata 2\nf1\nfrom :11\nM 100644 :1 f1\n\n\
        commit refs/heads/from_side\nmark :15\ncommitter A <a@a> 1200000000 +0000\ndata 2\nf2\nfrom :14\nM 100644 :2 f2\n\n\
        done\n";
    git_with(&repo, &["fast-import", "--quiet", "--done"], stream.as_bytes()).unwrap();

    let until = until_long();
    let main = git(&repo, &["rev-parse", "refs/heads/main"]);
    let from_side = git(&repo, &["rev-parse", "refs/heads/from_side"]);
    let side = git(&repo, &["rev-parse", "refs/heads/side"]);
    let tree_of = |c: &str| git(&repo, &["rev-parse", &format!("{c}^{{tree}}")]);

    // Skewed timestamps on main: must follow strict first-parent order c0 -> c1 -> m1.
    let line_main = main_line(&repo, &main, None, 100, &until).unwrap();
    let expected_main: Vec<_> = ["refs/heads/main~2", "refs/heads/main~1", "refs/heads/main"]
        .into_iter()
        .map(|r| {
            let c = git(&repo, &["rev-parse", r]);
            let t = tree_of(&c);
            (c, t)
        })
        .collect();
    assert_eq!(line_main, expected_main);

    // Stop at `main`: `side` is a SECOND-parent ancestor of `main`, so `from_side` must stop before `side`!
    let line_stop = main_line(&repo, &from_side, Some(&main), 100, &until).unwrap();
    let expected_stop: Vec<_> = ["refs/heads/from_side~1", "refs/heads/from_side"]
        .into_iter()
        .map(|r| {
            let c = git(&repo, &["rev-parse", r]);
            let t = tree_of(&c);
            (c, t)
        })
        .collect();
    assert_eq!(line_stop, expected_stop);

    // Max-count cap keeps only the newest N commits, oldest first.
    let capped = main_line(&repo, &main, None, 2, &until).unwrap();
    assert_eq!(capped, expected_main[1..]);

    // Shallow file stops cleanly at `side` (including `side`, excluding `c0`).
    std::fs::write(repo.join("shallow"), format!("{side}\n")).unwrap();
    let shallow_line = main_line(&repo, &from_side, None, 100, &until).unwrap();
    assert_eq!(shallow_line.len(), 3);
    assert_eq!(shallow_line[0].0, side);
    assert_eq!(shallow_line[2].0, from_side);

    // Missing commit returns `git_history_missing`.
    let err = main_line(&repo, &"1".repeat(40), None, 100, &until).unwrap_err();
    assert!(err.is("git_history_missing"), "{err:?}");

    // Expired deadline returns `git_too_large`.
    let zero = Until::new(Duration::ZERO, &Arc::new(AtomicBool::new(false)));
    let err = main_line(&repo, &main, None, 100, &zero).unwrap_err();
    assert!(err.is("git_too_large"), "{err:?}");
}
