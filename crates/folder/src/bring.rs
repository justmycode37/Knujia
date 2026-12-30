//! A head start for a new directory: what was installed and built in another one. Snapshots don't
//! have that, and making it again can take minutes.

use crate::disk::{self, What};
use crate::ignore::Ignore;
use knujia_core::Result;
use knujia_core::paths::is_reserved_name;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use std::path::Path;
use std::sync::Arc;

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
