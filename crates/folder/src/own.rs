use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat, renameat};
use rustix::io::{Errno, Result as Io};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::Path;

/// A directory with files of our own, where an agent can write too. The agent may be locked in there
/// while we are not, and what it puts in the place of a directory or a file can lead anywhere. So
/// everything is opened one name after the other, and what was opened once stays the same.
pub struct Own(OwnedFd);

/// Nothing that we write for ourselves is larger, except for the index.
pub const MOST: u64 = if cfg!(test) { 4 << 20 } else { 64 << 20 };

/// Opens a file, or makes it. When several do that at the same moment, macOS tells some of them that
/// there is no such file, and they only have to ask again.
pub fn open_or_make(mut open: impl FnMut() -> Result<File>) -> Result<File> {
    for _ in 0..10 {
        match open() {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            opened => return opened,
        }
    }
    open()
}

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
        let open = || Ok(File::from(openat(&self.0, name, how | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?));
        let file = if how.contains(OFlags::CREATE) { open_or_make(open) } else { open() }?;
        if file.metadata()?.is_file() { Ok(file) } else { Err(Error::other("it is no file")) }
    }

    /// All of it or an error, as half of something would pass for the whole.
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let mut data = vec![];
        self.file(name, OFlags::RDONLY)?.take(MOST + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MOST { Err(Error::new(ErrorKind::FileTooLarge, "it is larger than anything we write")) } else { Ok(data) }
    }

    /// In one step, so nobody reads half of it. Others may write the same file at the same time.
    pub fn write(&self, name: &str, data: &[u8]) -> Result<()> {
        self.put(name, |mut file| file.write_all(data))
    }

    /// The same for what has to be there after a power cut too, once [`Own::sync`] is done.
    pub fn write_through(&self, name: &str, data: &[u8]) -> Result<()> {
        self.put(name, |mut file| file.write_all(data).and_then(|()| Ok(rustix::fs::fsync(&file)?)))
    }

    /// Everything in here that was written through is on the disk.
    pub fn sync(&self) -> Result<()> {
        // On a Mac only this empties what the disk itself holds back.
        File::from(self.0.try_clone()?).sync_all()
    }

    fn put(&self, name: &str, write: impl FnOnce(File) -> Result<()>) -> Result<()> {
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(Error::other)?;
        let new = format!(".{name}.{:x}", u64::from_le_bytes(random));
        let written = self.file(&new, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL).and_then(write);
        knujia_core::plug::moment();
        written.and_then(|()| self.rename(&new, name)).inspect_err(|_| self.remove(&new))
    }

    pub fn rename(&self, name: &str, new: &str) -> Result<()> {
        Ok(renameat(&self.0, name, &self.0, new)?)
    }

    pub fn names(&self) -> Result<Vec<String>> {
        Ok(self.written()?.into_iter().map(|(_, name)| name).collect())
    }

    /// Everything in here, and when it was written, in nanoseconds since 1970.
    pub fn written(&self) -> Result<Vec<(i64, String)>> {
        Ok(crate::disk::list(self.as_fd())?.into_iter().filter_map(|(name, _, stat)| Some((stat.mtime, String::from_utf8(name).ok()?))).collect())
    }

    pub fn remove(&self, name: &str) {
        _ = crate::disk::remove(self.as_fd(), name);
    }

    /// Also a directory with everything in it, but nothing that a link in there leads to.
    pub fn remove_all(&self, name: &str) {
        _ = crate::disk::remove_all(self.as_fd(), name);
    }
}

impl AsFd for Own {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
