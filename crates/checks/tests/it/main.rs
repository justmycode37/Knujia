use knujia_checks::{Ended, Group, Outcome, Preview, Products, Running, Slots, Stop, run, start};
use knujia_core::objects::{Draft, FileRef, Kind, MemoryStore, EMPTY_TREE};
use knujia_core::policy::{Check, Measure};
use knujia_core::{Hash, Result};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A hub's data, a person's home and a store, all in a temporary directory.
struct World {
    dir: tempfile::TempDir,
    store: MemoryStore,
    slots: Slots,
}

impl World {
    fn new(count: usize) -> World {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [("home/.ssh/id", "SECRET"), ("home/Documents/diary", "SECRET"), ("hub/shop.db", "SECRET"), ("shop/.knujia/agents/ann/a", "SECRET"), ("home/.nvm/node", "TOOL"), ("home/.local/share/uv/python/3.11", "TOOL"), ("home/.local/share/uv/credentials/a", "SECRET"), ("home/.dotnet/corefx/key", "SECRET"), ("home/.dotnet/sdk", "TOOL")] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let slots = slots(dir.path(), count);
        World { dir, store: MemoryStore::default(), slots }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn tree(&mut self, files: &[(&str, &str)]) -> Hash {
        let mut draft = Draft::new(&self.store);
        let edits = files.iter().map(|(path, text)| (path.to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text.as_bytes()) }))).collect();
        let tree = draft.apply(*EMPTY_TREE, &edits).unwrap().tree;
        let new = draft.new;
        self.store.keep(new);
        tree
    }

    fn check(&mut self, check: &Check) -> Outcome {
        let tree = self.tree(&[("a.txt", "one\n")]);
        let slot = self.slots.take(&self.store, tree, &Stop::default()).unwrap();
        run(&slot, check, &Stop::default())
    }

    /// What a command prints. Failing on purpose is what makes it visible.
    fn says(&mut self, line: &str) -> String {
        let outcome = self.check(&check(&format!("({line}) 2>&1; exit 9")));
        assert!(outcome.detail.starts_with("Exit code 9."), "{outcome:?}");
        outcome.output
    }
}

fn slots(dir: &std::path::Path, count: usize) -> Slots {
    let slots = Slots::new(&dir.join("hub/slots"), count, &dir.join("home"), &[&dir.join("hub")]).unwrap();
    // These tests are about something else than the disk of whoever runs them.
    slots.keep_free(0);
    slots
}

fn check(line: &str) -> Check {
    Check { timeout_s: 100, ..Check::new("test", line) }
}

/// Our own checks run these tests in a sandbox. On macOS it can't hold another one, and on Linux those
/// inside look as if they belonged to the outer one.
fn sandboxed() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    if let Ok(limits) = fs::read_to_string("/proc/self/limits") {
        return !limits.lines().any(|line| line.starts_with("Max file locks") && line.contains("unlimited"));
    }
    let works = || Command::new("sandbox-exec").args(["-p", "(version 1) (allow default) (deny file-write* (literal \"/nowhere\"))", "true"]).status().unwrap().success();
    !*KNOWN.get_or_init(works)
}

/// What the system says when the sandbox refuses something.
const REFUSED: &str = if cfg!(target_os = "macos") { "Operation not permitted" } else { "ermission denied" };

/// One that has ended still has its number until somebody has asked how.
fn running(pid: &str) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.contains(") Z"),
        Err(_) => Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success(),
    }
}

/// It has ended, or is about to: a killed process needs a moment.
fn gone(pid: &str) -> bool {
    wait_for("the end of a process", || (!running(pid)).then_some(true))
}

fn wait_for<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = get() {
            return found;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

mod endings;
mod escapes;
mod output;
mod products;
mod warm;
