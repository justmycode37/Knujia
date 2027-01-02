//! Reproducible `--release` benchmarks for Git tree diffing, history import, `Mirror::add`, and `Mirror::incoming`.
//! Run: `cargo test --release -p knujia-git bench_all -- --ignored --nocapture`

use crate::import::history;
use crate::objects::{Reader, Trees, Until, main_line};
use knujia_core::Hash;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, NewObjects};
use knujia_git::{Came, Change, Commit, Mirror, Past};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "gc.auto=0", "-c", "core.ignoreCase=false"])
        .arg("--git-dir")
        .arg(dir)
        .args(args)
        .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Builds a bare repo with `dirs` directories of `files_per_dir` files each under `src/d{k}/f{n}.rs`,
/// and `commits` commits where each commit edits 2 files in one directory.
fn make_repo(dir: &Path, commits: usize, dirs: usize, files_per_dir: usize) {
    assert!(Command::new("git").arg("--git-dir").arg(dir).args(["init", "-q", "--bare", "-b", "main"]).status().unwrap().success());
    let mut child = Command::new("git")
        .arg("--git-dir")
        .arg(dir)
        .args(["fast-import", "--quiet", "--done"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufWriter::with_capacity(1 << 20, child.stdin.take().unwrap());
    let write_file = |out: &mut BufWriter<_>, d: usize, f: usize, ver: usize| {
        let body = format!("// dir {d} file {f} version {ver}\npub fn f_{d}_{f}() -> usize {{ {ver} }}\n");
        write!(out, "M 100644 inline src/d{d}/f{f:04}.rs\ndata {}\n{body}\n", body.len()).unwrap();
    };
    for i in 0..commits {
        let msg = format!("Step {i:06}");
        write!(out, "commit refs/heads/main\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}\n", 1_600_000_000 + i, msg.len()).unwrap();
        if i == 0 {
            for d in 0..dirs {
                for f in 0..files_per_dir {
                    write_file(&mut out, d, f, 0);
                }
            }
        } else {
            let d = i % dirs;
            let f1 = (i * 7919) % files_per_dir;
            let f2 = (i * 7919 + 137) % files_per_dir;
            write_file(&mut out, d, f1, i);
            write_file(&mut out, d, f2, i);
        }
        writeln!(out).unwrap();
    }
    out.write_all(b"done\n").unwrap();
    drop(out);
    assert!(child.wait().unwrap().success());
}

fn median(mut runs: Vec<Duration>) -> Duration {
    runs.sort();
    runs[runs.len() / 2]
}

fn run_bench<S, R>(name: &str, reps: usize, mut setup: impl FnMut(usize) -> S, mut run: impl FnMut(&mut S) -> R, mut check: impl FnMut(S, R)) -> Duration {
    let mut runs = Vec::with_capacity(reps);
    for i in 0..reps {
        let mut state = setup(i);
        let start = Instant::now();
        let res = run(&mut state);
        runs.push(start.elapsed());
        check(state, res);
    }
    let med = median(runs.clone());
    let detail: Vec<String> = runs.iter().map(|d| format!("{:.2}ms", d.as_secs_f64() * 1000.0)).collect();
    println!("{name:54} median={:>9.2}ms  runs=[{}]", med.as_secs_f64() * 1000.0, detail.join(", "));
    med
}

fn change(id: usize, c: &Commit, origin: bool) -> Change {
    Change {
        id: ChangeId(id as i64),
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
        origin: origin.then(|| c.origin.clone()),
    }
}

#[test]
#[ignore]
fn bench_all() {
    let dir = tempfile::TempDir::new().unwrap();
    let until = Until::new(Duration::from_secs(3600), &Arc::new(AtomicBool::new(false)));
    let reps = 5;

    println!("\n=== Knujia Git Performance Benchmarks (median of {reps} runs) ===");

    // 1. Trees::compare across 2,000 commits in a repo with 300 files per directory (3 dirs = 900 files).
    {
        let repo = dir.path().join("b1_trees");
        make_repo(&repo, 2_000, 3, 300);
        let head = git(&repo, &["rev-parse", "main"]);
        let mut reader = Reader::open(&repo, Some(until.clone())).unwrap();
        let line = main_line(&mut reader, &head, 10_000, |_, _| Ok(true)).unwrap();
        assert_eq!(line.len(), 2_000);

        run_bench(
            "1a. Trees::compare indiv (2000 commits, 300 files/dir)",
            reps,
            |_| Trees::open(&repo, &until).unwrap(),
            |trees| {
                let mut prev: Option<&str> = None;
                let mut total = 0usize;
                for (_, tree) in &line {
                    total += trees.compare(prev, Some(tree)).unwrap().len();
                    prev = Some(tree.as_str());
                }
                total
            },
            |_, total| assert_eq!(total, 900 + 1999 * 2),
        );

        run_bench(
            "1b. Trees::compare_many wave (2000 commits, 300/dir)",
            reps,
            |_| Trees::open(&repo, &until).unwrap(),
            |trees| {
                let mut total = trees.compare_many(&[(None, Some(line[0].1.as_str()))], usize::MAX).unwrap()[0].len();
                let mut prev = Some(line[0].1.as_str());
                for chunk in line[1..].chunks(500) {
                    let mut pairs = Vec::with_capacity(chunk.len());
                    for (_, tree) in chunk {
                        pairs.push((prev, Some(tree.as_str())));
                        prev = Some(tree.as_str());
                    }
                    total += trees.compare_many(&pairs, usize::MAX).unwrap().iter().map(Vec::len).sum::<usize>();
                }
                total
            },
            |_, total| assert_eq!(total, 900 + 1999 * 2),
        );
    }

    // 2. Full import::history on a 3,000-commit repo with 200 files/dir (3 dirs = 600 files).
    {
        let repo = dir.path().join("b2_import");
        make_repo(&repo, 3_000, 3, 200);
        let head = git(&repo, &["rev-parse", "main"]);

        run_bench(
            "2.  import::history (3000 commits, 200 files/dir)",
            reps,
            |_| MemoryStore::default(),
            |store| {
                let mut count = 0usize;
                let arrived = history(&repo, &head, &until, false, store, |store: &mut MemoryStore, new: NewObjects, commit| {
                    store.keep(new);
                    if commit.is_some() {
                        count += 1;
                    }
                    Ok(())
                })
                .unwrap();
                (count, arrived)
            },
            |_, (count, arrived)| {
                assert_eq!(count, 3_000);
                assert_eq!(arrived.same, 600);
                assert!(arrived.others.is_empty());
            },
        );
    }

    // 3a. Mirror::add on 2,000 imported `origin` commits.
    {
        let repo = dir.path().join("b3a_src");
        make_repo(&repo, 2_000, 2, 20);
        let orig_head = git(&repo, &["rev-parse", "main"]);
        let seed_dir = dir.path().join("b3a_seed");
        let seed = Mirror::open(&seed_dir, "main", None).unwrap();
        let mut store = MemoryStore::default();
        let (mut all, mut in_git): (Vec<Commit>, HashMap<_, _>) = Default::default();
        seed.import(Came::Folder(&repo), Duration::from_secs(3600), &mut store, |store: &mut MemoryStore, mut new, commit| {
            in_git.extend(std::mem::take(&mut new.in_git));
            store.keep(new);
            all.extend(commit);
            Ok(())
        })
        .unwrap();
        let past = Past::of(&seed_dir);
        for (hash, (_, name)) in in_git {
            store.0.blobs.insert(hash, past.content(&name).unwrap().into());
        }
        let came: Vec<Change> = all.iter().enumerate().map(|(i, c)| change(i + 1, c, true)).collect();
        let past_src = seed_dir.with_extension("past").join("objects");

        run_bench(
            "3a. Mirror::add (2000 imported origin commits)",
            reps,
            |iter| {
                let m_dir = dir.path().join(format!("b3a_run_{iter}"));
                let p_obj = m_dir.with_extension("past").join("objects");
                crate::past::take(&past_src, &p_obj, true).unwrap();
                let mirror = Mirror::open(&m_dir, "main", None).unwrap();
                (m_dir, mirror)
            },
            |(_, mirror)| mirror.add(&came, &store).unwrap(),
            |(m_dir, _), ()| assert_eq!(git(&m_dir, &["rev-parse", "main"]), orig_head),
        );
    }

    // 3b. Mirror::add on 200 `origin` commits following 1 non-origin commit (verifying bit-for-bit identical SHA).
    {
        let repo = dir.path().join("b3b_src");
        make_repo(&repo, 200, 2, 10);
        let seed_dir = dir.path().join("b3b_seed");
        let seed = Mirror::open(&seed_dir, "main", None).unwrap();
        let mut store = MemoryStore::default();
        let (mut all, mut in_git): (Vec<Commit>, HashMap<_, _>) = Default::default();
        seed.import(Came::Folder(&repo), Duration::from_secs(3600), &mut store, |store: &mut MemoryStore, mut new, commit| {
            in_git.extend(std::mem::take(&mut new.in_git));
            store.keep(new);
            all.extend(commit);
            Ok(())
        })
        .unwrap();
        let past = Past::of(&seed_dir);
        for (hash, (_, name)) in in_git {
            store.0.blobs.insert(hash, past.content(&name).unwrap().into());
        }
        let mut draft = Draft::new(&store);
        let edits: Edits = BTreeMap::from([("local.txt".to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(b"local\n".as_slice()) }))]);
        let local_tree: Hash = draft.apply(*EMPTY_TREE, &edits).unwrap().tree;
        store.keep(draft.new);

        let mut changes = vec![Change {
            id: ChangeId(1),
            tree: local_tree,
            author: "opus-1".into(),
            person: false,
            on_behalf_of: None,
            model: "claude-opus-5-6".into(),
            at: 1_700_000_000_000,
            summary: "Local initial".into(),
            why: String::new(),
            ruled_out: String::new(),
            task: None,
            reviewers: vec![],
            origin: None,
        }];
        for (i, c) in all.iter().enumerate() {
            changes.push(change(i + 2, c, true));
        }

        // Compute bit-for-bit reference SHA by adding one change at a time.
        let past_src = seed_dir.with_extension("past").join("objects");
        let ref_dir = dir.path().join("b3b_ref");
        crate::past::take(&past_src, &ref_dir.with_extension("past").join("objects"), true).unwrap();
        let ref_mirror = Mirror::open(&ref_dir, "main", None).unwrap();
        for c in &changes {
            ref_mirror.add(std::slice::from_ref(c), &store).unwrap();
        }
        let expected_head = git(&ref_dir, &["rev-parse", "main"]);

        run_bench(
            "3b. Mirror::add (1 non-origin + 200 origin)",
            reps,
            |iter| {
                let m_dir = dir.path().join(format!("b3b_run_{iter}"));
                crate::past::take(&past_src, &m_dir.with_extension("past").join("objects"), true).unwrap();
                let mirror = Mirror::open(&m_dir, "main", None).unwrap();
                (m_dir, mirror)
            },
            |(_, mirror)| mirror.add(&changes, &store).unwrap(),
            |(m_dir, _), ()| assert_eq!(git(&m_dir, &["rev-parse", "main"]), expected_head),
        );
    }

    // 4. Mirror::incoming on a 100-commit branch on top of a 2,000-commit repo.
    {
        let remote = dir.path().join("b4_remote");
        make_repo(&remote, 2_000, 2, 20);
        let base_head = git(&remote, &["rev-parse", "main"]);

        let m_dir = dir.path().join("b4_mirror");
        let mirror = Mirror::open(&m_dir, "main", Some(remote.to_str().unwrap())).unwrap();
        let mut store = MemoryStore::default();
        let (mut all, mut in_git): (Vec<Commit>, HashMap<_, _>) = Default::default();
        mirror
            .import(Came::Folder(&remote), Duration::from_secs(3600), &mut store, |store: &mut MemoryStore, mut new, commit| {
                in_git.extend(std::mem::take(&mut new.in_git));
                store.keep(new);
                all.extend(commit);
                Ok(())
            })
            .unwrap();
        let past = Past::of(&m_dir);
        for (hash, (_, name)) in in_git {
            store.0.blobs.insert(hash, past.content(&name).unwrap().into());
        }
        let mut came: Vec<Change> = all.iter().enumerate().map(|(i, c)| change(i + 1, c, true)).collect();
        // Add 1 local commit ahead of base so trunk and remote diverge slightly (realistic worst-case incoming).
        let mut draft = Draft::new(&store);
        let edits: Edits = BTreeMap::from([("local.txt".to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(b"ours\n".as_slice()) }))]);
        let ours_tree = draft.apply(came.last().unwrap().tree, &edits).unwrap().tree;
        store.keep(draft.new);
        came.push(Change {
            id: ChangeId(came.len() as i64 + 1),
            tree: ours_tree,
            author: "opus-1".into(),
            person: false,
            on_behalf_of: None,
            model: String::new(),
            at: 1_700_100_000_000,
            summary: "Ours".into(),
            why: String::new(),
            ruled_out: String::new(),
            task: None,
            reviewers: vec![],
            origin: None,
        });
        mirror.add(&came, &store).unwrap();

        // Append 100 commits to remote on top of base_head.
        let mut child = Command::new("git")
            .arg("--git-dir")
            .arg(&remote)
            .args(["fast-import", "--quiet", "--done"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufWriter::new(child.stdin.take().unwrap());
        for i in 0..100 {
            let from = if i == 0 { format!("from {base_head}\n") } else { String::new() };
            let msg = format!("Incoming {i:03}");
            let body = format!("incoming content {i}\n");
            write!(
                out,
                "commit refs/heads/main\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}\n{from}M 100644 inline src/d0/f{:04}.rs\ndata {}\n{body}\n\n",
                1_700_200_000 + i,
                msg.len(),
                i % 20,
                body.len(),
            )
            .unwrap();
        }
        out.write_all(b"done\n").unwrap();
        drop(out);
        assert!(child.wait().unwrap().success());

        // Fetch incoming branch into mirror (just as exchange() does before calling incoming()).
        let branch_tip = mirror.exchange().unwrap().unwrap();
        assert_eq!(branch_tip, git(&remote, &["rev-parse", "main"]));

        run_bench(
            "4.  Mirror::incoming (100 commits on 2000-commit)",
            reps,
            |_| (),
            |_| mirror.incoming(&branch_tip, &store).unwrap(),
            |_, inc| assert_eq!(inc.commit.summary, "Incoming 099, and 99 more commits"),
        );
    }
}
