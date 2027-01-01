//! How long it takes: `cargo test --release -p knujia-git --test numbers -- --ignored --nocapture`.
//! `COMMITS=100000` for more than 10,000.

use knujia_core::Hash;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{MemoryStore, NewObjects};
use knujia_git::{Came, Change, Commit, Mirror, Past};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A project of 5,000 files in 250 directories. Every commit changes three of them.
fn repository(dir: &Path, commits: usize) {
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command.arg("--git-dir").arg(dir).args(args);
        command
    };
    assert!(git(&["init", "-q", "--bare", "-b", "main"]).status().unwrap().success());
    let mut child = git(&["fast-import", "--quiet", "--done"]).stdin(Stdio::piped()).spawn().unwrap();
    let mut out = BufWriter::new(child.stdin.take().unwrap());
    let file = |out: &mut BufWriter<_>, n: usize, version: usize| {
        let mut text: String = (0..80).map(|line| format!("line {line} of file {n} says {}\n", (line * n) % 97)).collect();
        text.push_str(&format!("version {version}\n"));
        write!(out, "M 100644 inline src/d{}/s{}/f{n}.rs\ndata {}\n{text}\n", n % 25, n % 250, text.len()).unwrap();
    };
    for i in 0..commits {
        write!(out, "commit refs/heads/main\ncommitter Ann <a@example.org> {} +0000\ndata 30\nStep {i:024}\n", 1_600_000_000 + i).unwrap();
        if i == 0 {
            (0..5000).for_each(|n| file(&mut out, n, 0));
        } else {
            (0..3).for_each(|k| file(&mut out, (i * 7919 + k * 104_729) % 5000, i));
        }
        writeln!(out).unwrap();
    }
    out.write_all(b"done\n").unwrap();
    drop(out);
    assert!(child.wait().unwrap().success());
}

fn change(id: usize, commit: &Commit, tree: Hash) -> Change {
    Change {
        id: ChangeId(id as i64),
        tree,
        author: "opus-1".into(),
        person: false,
        on_behalf_of: None,
        model: "claude-opus-5-6".into(),
        at: commit.at,
        summary: commit.summary.clone(),
        why: commit.why.clone(),
        ruled_out: String::new(),
        task: None,
        reviewers: vec![],
        origin: None,
    }
}

#[test]
#[ignore]
fn numbers() {
    let commits = std::env::var("COMMITS").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    repository(&repo, commits);
    let time = |what: &str, from: Instant| println!("{what}: {:.2?}", from.elapsed());

    let mirror = Mirror::open(&dir.path().join("in"), "main", None).unwrap();
    let mut store = MemoryStore::default();
    let (mut all, mut in_git): (Vec<Commit>, HashMap<_, _>) = Default::default();
    let from = Instant::now();
    mirror
        .import(Came::Folder(&repo), Duration::from_secs(3600), &mut store, |store: &mut MemoryStore, mut new: NewObjects, commit| {
            in_git.extend(std::mem::take(&mut new.in_git));
            store.keep(new);
            all.extend(commit);
            Ok(())
        })
        .unwrap();
    time(&format!("{} commits in", all.len()), from);
    let past = Past::of(&dir.path().join("in"));
    in_git.into_iter().for_each(|(hash, (_, name))| _ = store.0.blobs.insert(hash, past.content(&name).unwrap().into()));
    let from = Instant::now();
    let came: Vec<Change> = all.iter().enumerate().map(|(i, c)| Change { origin: Some(c.origin.clone()), ..change(i + 1, c, c.tree) }).collect();
    mirror.add(&came, &store).unwrap();
    time("their mirror", from);

    let mirror = Mirror::open(&dir.path().join("out"), "main", None).unwrap();
    let trunk: Vec<Change> = all.iter().enumerate().map(|(i, c)| change(i + 1, c, c.tree)).collect();
    let (most, last) = trunk.split_at(trunk.len() - 60);
    let from = Instant::now();
    mirror.add(most, &store).unwrap();
    time(&format!("{} changes out", most.len()), from);
    let from = Instant::now();
    last.iter().for_each(|c| mirror.add(std::slice::from_ref(c), &store).unwrap());
    println!("one landing: {:.2?}", from.elapsed() / 60);
    let packs = || std::fs::read_dir(dir.path().join("out/objects/pack")).unwrap().filter(|f| f.as_ref().unwrap().path().extension().unwrap() == "pack").count();
    let (before, from) = (packs(), Instant::now());
    assert_eq!(mirror.exchange().unwrap(), None);
    time(&format!("{before} packs become {}", packs()), from);
}
