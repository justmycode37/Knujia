//! A history on its way to a hub that can't look into the folder: one pack, as Git itself sends it.

use crate::program::{Running, ask, failure, for_person, lacks, spawn};
use knujia_core::{Result, err};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// What a hub needs besides the pack.
pub struct Packed {
    pub head: String,
    /// Where the history ends, if it isn't all here.
    pub shallow: Vec<String>,
    git: Running,
    dir: PathBuf,
}

/// Begins to pack everything up to `HEAD`.
pub fn pack(dir: &Path) -> Result<Packed> {
    let line = |args: &[&str]| ask(dir, args).map(|text| text.trim_end_matches('\n').to_string());
    let head = line(&["rev-parse", "--verify", "HEAD"]).ok_or_else(|| err!("git_failed", "Git doesn't say what is newest in {}.", dir.display()))?;
    let shallow = line(&["rev-parse", "--path-format=absolute", "--git-path", "shallow"]).and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
    let mut git = spawn(for_person(dir).args(["pack-objects", "--revs", "--stdout", "--delta-base-offset", "--quiet"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    git.0.stdin.take().expect("it is piped").write_all(format!("{head}\n").as_bytes())?;
    Ok(Packed { head, shallow: shallow.lines().map(String::from).collect(), git, dir: dir.into() })
}

impl Packed {
    /// Hands it over in pieces of this size, each with where it begins.
    pub fn each(&mut self, size: usize, mut send: impl FnMut(u64, Vec<u8>) -> Result<()>) -> Result<()> {
        let mut out = self.git.0.stdout.take().expect("it is piped");
        let mut at = 0;
        loop {
            let mut piece = vec![];
            (&mut out).take(size as u64).read_to_end(&mut piece)?;
            if piece.is_empty() {
                break;
            }
            let begins = at;
            at += piece.len() as u64;
            send(begins, piece)?;
        }
        let mut said = vec![];
        self.git.0.stderr.take().expect("it is piped").read_to_end(&mut said)?;
        if self.git.0.wait()?.success() { Ok(()) } else { Err(lacks(&self.dir, failure("pack the history", &said))) }
    }
}

/// The addresses that Git on this computer commits with, here and elsewhere. They tell which old commits
/// are its person's own.
pub fn addresses(dir: &Path) -> Vec<String> {
    let all = ask(dir, &["config", "-z", "--get-regexp", r"^(user|author|committer)\.email$"]).unwrap_or_default();
    let mut all: Vec<String> = all.split('\0').filter_map(|entry| Some(entry.split_once('\n')?.1.trim().to_lowercase())).filter(|address| !address.is_empty()).collect();
    all.sort();
    all.dedup();
    all
}
