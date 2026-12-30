//! A head start for a new directory, from another one of the same project: its files, and what was
//! installed and built there. Snapshots don't have that, and making it again can take minutes.

use crate::disk::{self, Stat, Way, What};
use crate::ignore::Ignore;
use knujia_core::objects::FileRef;
use knujia_core::paths::is_reserved_name;
use knujia_core::Result;
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// The files that a new directory is going to have, and the directories they lie in.
struct Wanted<'a> {
    files: &'a HashMap<&'a str, FileRef>,
    dirs: HashSet<&'a str>,
}

/// Clones what `from` has of `files` to the same places in `to`, where nothing is yet. Says what is
/// there then, and how it looks.
///
/// The clones take no space, and they keep their times, so what was built from them in the other
/// directory needn't be built again in this one.
pub fn files(from: &Path, to: &Path, files: &HashMap<&str, FileRef>) -> Result<HashMap<String, Stat>> {
    let dirs = files.keys().flat_map(|path| path.match_indices('/').map(|(end, _)| &path[..end])).collect();
    let wanted = Wanted { files, dirs };
    let (source, target) = (disk::open_root(from)?, disk::open_root(to)?);
    let there: Vec<Vec<_>> = wanted.find(source.as_fd(), "")?.1.into_par_iter().map(|path| {
        let mut way = Way::new(target.as_fd());
        way.make(&path)?;
        copy(&from.join(&path), &to.join(&path))?;
        let Some((dir, name)) = way.to(&path)? else { return Ok(vec![]) };
        let Some((what, stat)) = disk::stat(dir, name)? else { return Ok(vec![]) };
        wanted.check(dir, path, what, stat)
    }).collect::<Result<_>>()?;
    Ok(there.into_iter().flatten().collect())
}

impl Wanted<'_> {
    /// Whether a directory holds nothing but what is wanted, so that it can be cloned as a whole.
    /// And what in it can be cloned if not: from something with installed packages too much would
    /// have to be removed again.
    fn find(&self, dir: BorrowedFd, path: &str) -> Result<(bool, Vec<String>)> {
        let found: Vec<(bool, Vec<String>)> = disk::list(dir)?.par_iter().map(|(name, what, _)| {
            let Ok(name) = std::str::from_utf8(name) else { return Ok((false, vec![])) };
            let path = format!("{path}{name}");
            match what {
                What::File(_) if self.files.contains_key(path.as_str()) => Ok((true, vec![path])),
                What::Dir if self.dirs.contains(path.as_str()) => {
                    let Some(inside) = disk::open_dir(dir, name)? else { return Ok((false, vec![])) };
                    let (whole, parts) = self.find(inside.as_fd(), &format!("{path}/"))?;
                    Ok((whole, if whole { vec![path] } else { parts }))
                }
                _ => Ok((false, vec![])),
            }
        }).collect::<Result<_>>()?;
        Ok((found.iter().all(|(whole, _)| *whole), found.into_iter().flat_map(|(_, parts)| parts).collect()))
    }

    /// Leaves only what is wanted of a clone, and says what that is. Somebody works in the other
    /// directory, so it can be anything.
    fn check(&self, dir: BorrowedFd, path: String, what: What, stat: Stat) -> Result<Vec<(String, Stat)>> {
        let name = name_of(&path);
        if what == What::Dir && self.dirs.contains(path.as_str())
            && let Some(inside) = disk::open_dir(dir, name)?
        {
            disk::open_up(inside.as_fd())?;
            let there: Vec<Vec<_>> = disk::list(inside.as_fd())?.into_par_iter().map(|(name, what, stat)| self.check(inside.as_fd(), format!("{path}/{}", String::from_utf8(name)?), what, stat)).collect::<Result<_>>()?;
            return Ok(there.into_iter().flatten().collect());
        }
        let file = disk::read(dir, name).ok().flatten().map(|(file, _)| file);
        if file.is_some() && file == self.files.get(path.as_str()).copied() {
            return Ok(vec![(path, stat)]);
        }
        disk::remove_all(dir, name)?;
        Ok(vec![])
    }
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Copies what is ignored in `from` to the same places in `to`, unless something is there already.
/// Each thing appears in one step, so nobody finds half of a `node_modules`. It is first made in
/// `state`, on the same disk.
///
/// That includes files with secrets, such as `.env`: it is the same person on the same computer, and
/// without them the product doesn't start here. They are ignored here too, so no hub ever gets them.
pub fn bring(from: &Path, to: &Path, state: &Path) -> Result<()> {
    let work = state.join("bringing");
    _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let (source, target) = (disk::open_root(from)?, disk::open_root(to)?);
    let done = below(source.as_fd(), target.as_fd(), from, "", &Ignore::defaults(), &work, 0);
    _ = std::fs::remove_dir_all(&work);
    done
}

fn below(source: BorrowedFd, target: BorrowedFd, from: &Path, path: &str, ignore: &Arc<Ignore>, work: &Path, depth: usize) -> Result<()> {
    let rules = disk::read(source, ".gitignore").ok().flatten();
    let ignore = rules.map_or_else(|| ignore.clone(), |(_, text)| ignore.with(path, &text));
    for (name, what, _) in disk::list(source)? {
        let Ok(name) = String::from_utf8(name) else { continue };
        if is_reserved_name(&name) || what == What::Other {
            continue;
        }
        let path = format!("{path}{name}");
        if ignore.ignores(&path, what == What::Dir) {
            // The programs in a Python environment point to where it was made. Whatever an agent
            // installs with them would end up in somebody else's.
            if disk::stat(target, &name)?.is_some() || from.join(&path).join("pyvenv.cfg").exists() {
                continue;
            }
            // Only a head start. Whoever needs it can still make it.
            if copy(&from.join(&path), &work.join("next")).is_ok() {
                let work = disk::open_root(work)?;
                match disk::move_to(work.as_fd(), "next", target, &name) {
                    Err(Errno::EXIST | Errno::NOTEMPTY) => {}
                    moved => moved?,
                }
            }
            _ = std::fs::remove_dir_all(work.join("next"));
            _ = std::fs::remove_file(work.join("next"));
        } else if what == What::Dir
            && depth < 100
            && let (Some(source), Some(target)) = (disk::open_dir(source, &name)?, disk::open_dir(target, &name)?)
        {
            below(source.as_fd(), target.as_fd(), from, &format!("{path}/"), &ignore, work, depth + 1)?;
        }
    }
    Ok(())
}

/// APFS copies a whole directory in one call, and the copy takes no space until it changes.
#[cfg(target_os = "macos")]
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // From sys/clonefile.h.
    const CLONE_NOFOLLOW: u32 = 1;
    let (from, to) = (CString::new(from.as_os_str().as_bytes())?, CString::new(to.as_os_str().as_bytes())?);
    // SAFETY: both are texts that end with a zero, and nothing else is passed.
    match unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Files share their space on Btrfs and XFS. They keep their times, because build tools compare
/// them.
#[cfg(not(target_os = "macos"))]
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
    }
    if meta.is_file() {
        std::fs::copy(from, to)?;
        return std::fs::File::options().append(true).open(to)?.set_modified(meta.modified()?);
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let name = entry?.file_name();
            copy(&from.join(&name), &to.join(&name))?;
        }
        return std::fs::File::open(to)?.set_modified(meta.modified()?);
    }
    Ok(())
}
