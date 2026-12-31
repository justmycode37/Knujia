//! A head start for a new directory, from another one of the same project: its files, and what was
//! installed and built there. Snapshots don't have that, and making it again can take minutes.

use crate::disk::{self, Stat, Way, What};
use crate::ignore::Ignore;
use crate::{Own, private};
use knujia_core::objects::FileRef;
use knujia_core::paths::{self, is_reserved_name};
use knujia_core::Result;
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
#[cfg(not(target_os = "macos"))]
use rustix::path::Arg;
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
pub fn files(from: &Path, to: BorrowedFd, files: &HashMap<&str, FileRef>) -> Result<HashMap<String, Stat>> {
    let dirs = files.keys().flat_map(|path| path.match_indices('/').map(|(end, _)| &path[..end])).collect();
    let wanted = Wanted { files, dirs };
    let source = disk::open_root(from)?;
    let there: Vec<Vec<_>> = wanted.find(source.as_fd(), "")?.1.into_par_iter().map(|path| {
        let (mut theirs, mut ours) = (Way::new(source.as_fd()), Way::new(to));
        ours.make(&path)?;
        let (Some((from, name)), Some((to, _))) = (theirs.to(&path)?, ours.to(&path)?) else { return Ok(vec![]) };
        copy(from, name, to, name)?;
        wanted.check(to, name, &path)
    }).collect::<Result<_>>()?;
    Ok(there.into_iter().flatten().collect())
}

impl Wanted<'_> {
    /// Whether a directory holds nothing but what is wanted, so that it can be cloned as a whole,
    /// which is six times faster than one by one. And what in it can be cloned if not: from something
    /// with installed packages too much would have to be removed again.
    fn find(&self, dir: BorrowedFd, path: &str) -> Result<(bool, Vec<String>)> {
        let found: Vec<(bool, Vec<String>)> = disk::list(dir)?.par_iter().map(|(name, what, _)| {
            let path = format!("{path}{}", String::from_utf8_lossy(name));
            match what {
                What::File(_) if self.files.contains_key(path.as_str()) => Ok((true, vec![path])),
                What::Dir if self.dirs.contains(path.as_str()) => {
                    let Some(inside) = disk::open_dir(dir, std::str::from_utf8(name)?)? else { return Ok((false, vec![])) };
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
    fn check(&self, dir: BorrowedFd, name: &str, path: &str) -> Result<Vec<(String, Stat)>> {
        if self.dirs.contains(path)
            && let Some(inside) = disk::open_dir(dir, name)?
        {
            disk::open_up(inside.as_fd())?;
            let there: Vec<Vec<_>> = disk::list(inside.as_fd())?.into_par_iter().map(|(name, ..)| {
                let name = String::from_utf8(name)?;
                self.check(inside.as_fd(), &name, &format!("{path}/{name}"))
            }).collect::<Result<_>>()?;
            return Ok(there.into_iter().flatten().collect());
        }
        let file = disk::read(dir, name).ok().flatten().map(|(file, _)| file);
        if file.is_some() && file == self.files.get(path).copied()
            && let Some((_, stat)) = disk::stat(dir, name)?
        {
            return Ok(vec![(path.into(), stat)]);
        }
        disk::remove_all(dir, name)?;
        Ok(vec![])
    }
}

/// Copies what is ignored in `from` to the same places in `to`, unless something is there already.
/// Each thing appears in one step, so nobody finds half of a `node_modules`. It is first made in
/// `own`, on the same disk.
///
/// With `files` that includes single ones, such as `.env`: it is the same person on the same computer,
/// and without them the product doesn't start here. Otherwise only directories come along, without
/// the secrets in them, because a file that somebody has named in a `.gitignore` is private. Nothing
/// that came like this ever goes to a hub, also if whoever works here changes what is ignored.
pub fn bring(from: &Path, to: &Path, own: &Own, files: bool) -> Result<()> {
    let (source, target) = (disk::open_root(from)?, disk::open_root(to)?);
    let done = below(source.as_fd(), target.as_fd(), "", &Ignore::defaults(), &To { own, files }, 0);
    _ = disk::remove_all(own.as_fd(), NEXT);
    done
}

struct To<'a> {
    own: &'a Own,
    files: bool,
}

/// What is about to appear.
const NEXT: &str = "bringing";

fn below(source: BorrowedFd, target: BorrowedFd, path: &str, ignore: &Arc<Ignore>, to: &To, depth: usize) -> Result<()> {
    let own = to.own.as_fd();
    let rules = disk::read(source, ".gitignore").ok().flatten();
    let ignore = rules.map_or_else(|| ignore.clone(), |(_, text)| ignore.with(path, &text));
    for (name, what, _) in disk::list(source)? {
        let Ok(name) = String::from_utf8(name) else { continue };
        if is_reserved_name(&name) || what == What::Other {
            continue;
        }
        let path = format!("{path}{name}");
        if ignore.ignores(&path, what == What::Dir) {
            if !to.files && what != What::Dir {
                continue;
            }
            // The programs in a Python environment point to where it was made. Whatever an agent
            // installs with them would end up in somebody else's.
            let is_python = || Ok::<_, Errno>(disk::open_dir(source, &name)?.is_some_and(|dir| matches!(disk::stat(dir.as_fd(), "pyvenv.cfg"), Ok(Some(_)))));
            if disk::stat(target, &name)?.is_some() || is_python()? {
                continue;
            }
            _ = disk::remove_all(own, NEXT);
            // Only a head start. Whoever needs it can still make it.
            if copy(source, &name, own, NEXT).is_ok() && (to.files || !paths::is_secret(&name) && private::take_out(own, NEXT).is_ok()) {
                private::add(to.own, &[path])?;
                match disk::move_to(own, NEXT, target, &name) {
                    Err(Errno::EXIST | Errno::NOTEMPTY) => {}
                    moved => moved?,
                }
            }
        } else if what == What::Dir
            && depth < 100
            && let (Some(source), Some(target)) = (disk::open_dir(source, &name)?, disk::open_dir(target, &name)?)
        {
            below(source.as_fd(), target.as_fd(), &format!("{path}/"), &ignore, to, depth + 1)?;
        }
    }
    Ok(())
}

/// APFS copies a whole directory in one call, and the copy takes no space until it changes.
#[cfg(target_os = "macos")]
fn copy(from: BorrowedFd, name: &str, to: BorrowedFd, new: &str) -> rustix::io::Result<()> {
    use rustix::fd::AsRawFd;
    use std::ffi::CString;
    // From sys/clonefile.h.
    const CLONE_NOFOLLOW: u32 = 1;
    let text = |name: &str| CString::new(name).map_err(|_| Errno::INVAL);
    let (name, new) = (text(name)?, text(new)?);
    // SAFETY: both are texts that end with a zero, and the directories are open until it returns.
    match unsafe { libc::clonefileat(from.as_raw_fd(), name.as_ptr(), to.as_raw_fd(), new.as_ptr(), CLONE_NOFOLLOW) } {
        0 => Ok(()),
        _ => Err(Errno::from_io_error(&std::io::Error::last_os_error()).unwrap_or(Errno::IO)),
    }
}

/// Files share their space on Btrfs and XFS. They keep their times, because build tools compare
/// them.
#[cfg(not(target_os = "macos"))]
fn copy(from: BorrowedFd, name: impl Arg + Copy, to: BorrowedFd, new: impl Arg + Copy) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, openat, readlinkat, symlinkat};
    use std::fs::File;
    if let Some(dir) = disk::open_dir(from, name)? {
        rustix::fs::mkdirat(to, new, Mode::from_raw_mode(0o777))?;
        let made = openat(to, new, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
        for (name, ..) in disk::list(dir.as_fd())? {
            copy(dir.as_fd(), &*name, made.as_fd(), &*name)?;
        }
        return File::from(made).set_modified(File::from(dir).metadata()?.modified()?);
    }
    let mut file = match openat(from, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Err(Errno::LOOP) => return Ok(symlinkat(readlinkat(from, name, vec![])?, to, new)?),
        // A socket.
        Err(Errno::NXIO) => return Ok(()),
        file => File::from(file?),
    };
    let meta = file.metadata()?;
    if meta.is_file() {
        let mut copy = File::from(openat(to, new, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?);
        std::io::copy(&mut file, &mut copy)?;
        copy.set_permissions(meta.permissions())?;
        copy.set_modified(meta.modified()?)?;
    }
    Ok(())
}
