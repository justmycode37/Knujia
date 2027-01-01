//! What a project came with: a Git repository of its own next to the mirror. Nobody adds to it, and
//! it stays when the mirror is made again. Files that only the past has are read out of it.

use crate::objects::Reader;
use crate::program::ask;
use knujia_core::{Result, err};
use std::fs::{File, copy, create_dir_all, hard_link, read_dir, remove_file, rename};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub struct Past {
    dir: PathBuf,
    /// Git answers one after the other, and starting it takes longer than an answer.
    reader: Mutex<Option<Reader>>,
}

impl Past {
    /// The past next to this mirror. It needn't be there.
    pub fn of(mirror: &Path) -> Past {
        Past { dir: dir_of(mirror), reader: Mutex::default() }
    }

    /// The next one to ask gets to see what is there now.
    pub fn renew(&self) {
        *self.reader.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The content of a file, by the name that Git has for it.
    pub fn content(&self, object: &str) -> Result<Vec<u8>> {
        let mut held = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        // A reader that has failed is none any more, and the next one begins anew.
        let mut reader = match held.take() {
            Some(reader) => reader,
            None => Reader::open(&self.dir, None)?,
        };
        let mut found = None;
        reader.each(&[object], |_, data| {
            found = data;
            Ok(())
        })?;
        *held = Some(reader);
        found.ok_or_else(|| {
            err!("git_history_missing", "This file is from before the project came to Knujia, and its content is not here any more.")
                .next("What is on trunk now is not affected. The Git repository that the project came from may still have it.")
        })
    }
}

pub fn dir_of(mirror: &Path) -> PathBuf {
    mirror.with_extension("past")
}

/// Where a repository on this computer has its objects, if ours can use them as they are.
pub fn objects_of(repo: &Path) -> Option<PathBuf> {
    let format = ask(repo, &["rev-parse", "--show-object-format"])?;
    let dir = ask(repo, &["rev-parse", "--path-format=absolute", "--git-path", "objects"])?;
    (format.trim() == "sha1").then(|| dir.trim_end_matches('\n').into())
}

/// Whether all that Git sees of a repository lies in this folder. A file with a few words in it is enough to lead
/// elsewhere, so whoever can write into the folder could name a repository that they can't read.
pub fn is_all_in(folder: &Path) -> bool {
    let links = |dir: &Path| read_dir(dir).is_ok_and(|entries| entries.flatten().any(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink())));
    let look = || {
        let folder = folder.canonicalize().ok()?;
        let common = ask(&folder, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let objects = objects_of(&folder)?;
        let is_in = [Path::new(common.trim_end_matches('\n')), &objects].iter().all(|dir| dir.canonicalize().is_ok_and(|dir| dir.starts_with(&folder)));
        let has_links = links(&objects) || read_dir(&objects).ok()?.flatten().any(|dir| links(&dir.path()));
        Some(is_in && !has_links && !objects.join("info/alternates").exists())
    };
    look().unwrap_or(false)
}

/// Gives one repository the objects of another without reading them: Git would write and check all of
/// it once more. If something is missing there, because somebody tidies up in it for example, a
/// fetch notices and brings everything.
///
/// Git never changes such a file, it only deletes it, so two names for one are as good as two files.
/// But only where nobody else looks after it: iCloud may take a file away and leave only its name.
pub fn take(from: &Path, to: &Path, may_link: bool) -> Result<()> {
    for dir in read_dir(from)? {
        let dir = dir?;
        let name = dir.file_name().to_string_lossy().into_owned();
        let is_pack = name == "pack";
        if !(is_pack || is_hex(&name, 2)) || !dir.file_type()?.is_dir() {
            continue;
        }
        let mut files = vec![];
        for file in read_dir(dir.path())? {
            let file = file?;
            let own = file.file_name().to_string_lossy().into_owned();
            let is_wanted = if is_pack { own.starts_with("pack-") && [".pack", ".rev", ".idx"].iter().any(|end| own.ends_with(end)) } else { is_hex(&own, 38) };
            if is_wanted && file.file_type()?.is_file() {
                files.push(own);
            }
        }
        // Git looks for the index first, and then what it is about has to be there.
        files.sort_by_key(|file| file.ends_with(".idx"));
        let to = to.join(&name);
        create_dir_all(&to)?;
        for file in files {
            share(&dir.path().join(&file), &to.join(&file), may_link)?;
            if file.ends_with(".pack") {
                // Tidying up would write all of it once more.
                File::create(to.join(&file).with_extension("keep"))?;
            }
        }
    }
    Ok(())
}

fn is_hex(name: &str, length: usize) -> bool {
    name.len() == length && name.bytes().all(|c| c.is_ascii_hexdigit())
}

/// On a Mac a copy costs neither time nor room either.
fn share(from: &Path, to: &Path, may_link: bool) -> Result<()> {
    if to.exists() {
        return Ok(());
    }
    let part = to.with_extension("part");
    _ = remove_file(&part);
    if !(may_link && hard_link(from, &part).is_ok()) {
        match copy(from, &part) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            done => done?,
        };
    }
    Ok(rename(&part, to)?)
}
