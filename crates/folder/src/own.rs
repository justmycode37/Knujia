use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat, renameat};
use rustix::io::{Errno, Result as Io};
use std::fs::File;
use std::io::{Error, Read, Result, Write};
use std::path::Path;

/// A directory with files of our own, where an agent can write too. The agent may be locked in there
/// while we are not, and what it puts in the place of a directory or a file can lead anywhere. So
/// everything is opened one name after the other, and what was opened once stays the same.
pub struct Own(OwnedFd);

/// What we write for ourselves is small, except for the index.
const MOST: u64 = 16 << 20;

impl Own {
    pub fn open(root: &Path, below: &Path) -> Io<Own> {
        Own::find(root, below, false)
    }

    /// Makes what isn't there, except for `root`.
    pub fn make(root: &Path, below: &Path) -> Io<Own> {
        Own::find(root, below, true)
    }

    fn find(root: &Path, below: &Path, make: bool) -> Io<Own> {
        let open = |at: BorrowedFd, name: &Path| openat(at, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty());
        let mut at = open(CWD, root)?;
        for name in below {
            if make {
                match mkdirat(&at, name, Mode::RWXU) {
                    Err(Errno::EXIST) => {}
                    made => made?,
                }
            }
            at = open(at.as_fd(), name.as_ref())?;
        }
        Ok(Own(at))
    }

    /// No pipe holds us up.
    pub fn file(&self, name: &str, how: OFlags) -> Result<File> {
        let open = || openat(&self.0, name, how | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR);
        // If two make the same file at the same moment, macOS tells one of them that it isn't there.
        let file = File::from(open().or_else(|e| if e == Errno::NOENT && how.contains(OFlags::CREATE) { open() } else { Err(e) })?);
        if file.metadata()?.is_file() { Ok(file) } else { Err(Error::other("it is no file")) }
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let mut data = vec![];
        self.file(name, OFlags::RDONLY)?.take(MOST).read_to_end(&mut data)?;
        Ok(data)
    }

    /// In one step, so nobody reads half of it. Others may write the same file at the same time.
    pub fn write(&self, name: &str, data: &[u8]) -> Result<()> {
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(Error::other)?;
        let new = format!(".{name}.{:x}", u64::from_le_bytes(random));
        let written = self.file(&new, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL).and_then(|mut file| file.write_all(data));
        knujia_core::plug::moment();
        written.and_then(|()| self.rename(&new, name)).inspect_err(|_| self.remove(&new))
    }

    pub fn rename(&self, name: &str, new: &str) -> Result<()> {
        Ok(renameat(&self.0, name, &self.0, new)?)
    }

    pub fn names(&self) -> Result<Vec<String>> {
        Ok(crate::disk::list(self.as_fd())?.into_iter().filter_map(|(name, ..)| String::from_utf8(name).ok()).collect())
    }

    pub fn remove(&self, name: &str) {
        _ = crate::disk::remove(self.as_fd(), name);
    }
}

impl AsFd for Own {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
