//! The system calls. Everything goes through open directories, one name at a time, so a link in the
//! place of a directory never leads out of the folder.

use knujia_core::objects::{FileRef, Kind, MAX_FILE};
use knujia_core::paths::MOST_DIRS;
use knujia_core::{Hash, Result, fail};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, Timespec, Timestamps};
use rustix::path::Arg;
use rustix::io::{Errno, Result as Io};
use rustix::time::ClockId;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
#[cfg(target_os = "macos")]
use unicode_normalization::UnicodeNormalization;

/// How a file looks from outside. A file that looks the same is the same.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stat {
    pub size: u64,
    /// Nanoseconds since 1970.
    pub mtime: i64,
    pub ctime: i64,
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    File(Kind),
    Dir,
    /// A socket, a pipe, a device.
    Other,
}

const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// Fails for a link. Whoever could put one here would decide what gets overwritten and deleted.
pub fn open_root(path: &Path) -> Io<OwnedFd> {
    rustix::fs::open(path, DIR, Mode::empty())
}

/// Opens a directory. `None` if there is none under that name.
pub fn open_dir(at: BorrowedFd, name: impl Arg) -> Io<Option<OwnedFd>> {
    match rustix::fs::openat(at, name, DIR, Mode::empty()) {
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(None),
        found => found.map(Some),
    }
}

pub type Item = (Vec<u8>, What, Stat);

#[cfg(not(target_os = "macos"))]
mod look {
    use super::*;

    /// What is there under exactly this name.
    pub fn stat(at: BorrowedFd, name: &str) -> Io<Option<(What, Stat)>> {
        match rustix::fs::statat(at, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT | Errno::NOTDIR) => Ok(None),
            found => found.map(|s| Some(look_at(&s))),
        }
    }

    /// Everything in a directory, except for itself and the one above.
    pub fn list(dir: BorrowedFd) -> Io<Vec<Item>> {
        let mut out = vec![];
        for entry in rustix::fs::Dir::read_from(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                // Gone already, as if it had never been there.
                Err(Errno::NOENT) => {}
                found => {
                    let (what, stat) = look_at(&found?);
                    out.push((name.to_bytes().to_vec(), what, stat));
                }
            }
        }
        Ok(out)
    }
}

/// One call of macOS lists a directory together with everything we want to know about the files,
/// which is many times faster than asking for each. It also tells the true name of a file, because
/// "readme" opens "README" there.
#[cfg(target_os = "macos")]
mod look {
    use super::*;
    use rustix::fd::AsRawFd;

    const ALL: libc::attrlist = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_NAME | libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_MODTIME | libc::ATTR_CMN_CHGTIME | libc::ATTR_CMN_ACCESSMASK | libc::ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_DATALENGTH,
        forkattr: 0,
    };

    /// What is there under exactly this name, except that the same letters may be written in
    /// different ways ("ä" as one character or as two).
    pub fn stat(at: BorrowedFd, name: &str) -> Io<Option<(What, Stat)>> {
        let path = CString::new(name).map_err(|_| Errno::INVAL)?;
        let (mut list, mut buffer) = (ALL, [0u32; 512]);
        // SAFETY: the kernel writes at most the size of the buffer, which is aligned as it wants.
        let result = unsafe {
            libc::getattrlistat(at.as_raw_fd(), path.as_ptr(), (&raw mut list).cast(), buffer.as_mut_ptr().cast(), size_of_val(&buffer), libc::FSOPT_NOFOLLOW as _)
        };
        if result != 0 {
            return match last_error() {
                Errno::NOENT | Errno::NOTDIR => Ok(None),
                e => Err(e),
            };
        }
        // SAFETY: any four numbers are sixteen bytes.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size_of_val(&buffer)) };
        let size = u32::from_ne_bytes(bytes[..4].try_into().expect("four bytes")) as usize;
        let (real, what, stat) = bytes.get(..size).and_then(item).ok_or(Errno::IO)?;
        let same = real == name.as_bytes() || std::str::from_utf8(&real).is_ok_and(|real| !name.is_ascii() && real.nfc().eq(name.nfc()));
        Ok(same.then_some((what, stat)))
    }

    /// Everything in a directory, except for itself and the one above.
    pub fn list(dir: BorrowedFd) -> Io<Vec<Item>> {
        // The descriptor remembers how far it was read, and this may be the second look.
        rustix::fs::seek(dir, rustix::fs::SeekFrom::Start(0))?;
        let (mut list, mut buffer, mut out) = (ALL, vec![0u32; 1 << 14], vec![]);
        loop {
            // SAFETY: the kernel writes at most the size of the buffer, which is aligned as it wants.
            let count = unsafe { libc::getattrlistbulk(dir.as_raw_fd(), (&raw mut list).cast(), buffer.as_mut_ptr().cast(), size_of_val(&buffer[..]), 0) };
            match count {
                0 => return Ok(out),
                1.. => {}
                _ => return Err(last_error()),
            }
            // SAFETY: a list of numbers can be read as bytes.
            let mut rest = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size_of_val(&buffer[..])) };
            for _ in 0..count {
                let size = rest.first_chunk().map_or(0, |size| u32::from_ne_bytes(*size) as usize);
                let (entry, after) = rest.split_at_checked(size).ok_or(Errno::IO)?;
                out.push(item(entry).ok_or(Errno::IO)?);
                rest = after;
            }
        }
    }

    fn last_error() -> Errno {
        Errno::from_io_error(&std::io::Error::last_os_error()).unwrap_or(Errno::IO)
    }

    /// Reads one entry: its size, which attributes it has, and those attributes one after the other.
    fn item(entry: &[u8]) -> Option<Item> {
        let mut at = 4;
        let mut next = |size: usize| {
            let bytes = entry.get(at..at + size)?;
            at += size;
            Some((at - size, bytes))
        };
        let number = |bytes: &[u8]| bytes.first_chunk().map(|b| u32::from_ne_bytes(*b));
        let long = |bytes: &[u8]| bytes.first_chunk().map(|b| i64::from_ne_bytes(*b));
        let given = next(20)?.1;
        let (common, file) = (number(given)?, number(&given[12..])?);
        if common != ALL.commonattr {
            return None;
        }
        let (start, name) = next(8)?;
        let (offset, length) = (number(name)? as usize, number(&name[4..])? as usize);
        // The length counts the zero at the end.
        let name = entry.get(start + offset..(start + offset + length).checked_sub(1)?)?.to_vec();
        let kind_of_object = number(next(4)?.1)?;
        let time = next(16)?.1;
        let mtime = nanos(long(time)?, long(&time[8..])?);
        let time = next(16)?.1;
        let ctime = nanos(long(time)?, long(&time[8..])?);
        let mode = number(next(4)?.1)?;
        let inode = long(next(8)?.1)? as u64;
        let size = if file & libc::ATTR_FILE_DATALENGTH != 0 { long(next(8)?.1)? as u64 } else { 0 };
        // From sys/vnode.h: a file, a directory, a link.
        let what = match kind_of_object {
            1 => What::File(kind(mode as _)),
            2 => What::Dir,
            5 => What::File(Kind::Link),
            _ => What::Other,
        };
        Some((name, what, Stat { size, mtime, ctime, inode }))
    }
}

pub use look::{list, stat};

fn look_at(s: &rustix::fs::Stat) -> (What, Stat) {
    let what = match FileType::from_raw_mode(s.st_mode as _) {
        FileType::RegularFile => What::File(kind(s.st_mode)),
        FileType::Symlink => What::File(Kind::Link),
        FileType::Directory => What::Dir,
        _ => What::Other,
    };
    let stat = Stat { size: s.st_size as u64, mtime: nanos(s.st_mtime as _, s.st_mtime_nsec as _), ctime: nanos(s.st_ctime as _, s.st_ctime_nsec as _), inode: s.st_ino as _ };
    (what, stat)
}

fn kind(mode: rustix::fs::RawMode) -> Kind {
    if mode & 0o100 != 0 { Kind::Executable } else { Kind::File }
}

/// The time by the clock that stamps files. On Linux that is a slower one, which was 200 ms behind
/// the usual one on a busy machine: long enough for an edit to look like the one before it.
pub fn now() -> i64 {
    #[cfg(target_os = "linux")]
    let clock = ClockId::RealtimeCoarse;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Realtime;
    let now = rustix::time::clock_gettime(clock);
    nanos(now.tv_sec, now.tv_nsec as _)
}

/// A file changed after this may change once more and look the same. Clocks of file systems don't
/// tick more often than every ten milliseconds everywhere.
pub fn settled() -> i64 {
    now() - 20_000_000
}

fn nanos(s: i64, ns: i64) -> i64 {
    s.saturating_mul(1_000_000_000).saturating_add(ns)
}

/// Whether something else lies there than one of these files: an edit, a directory, or what can't be
/// read. How a file looks says nothing here: being moved changes that too.
pub fn is_strange(at: BorrowedFd, name: &str, known: &[Option<FileRef>]) -> Io<bool> {
    Ok(stat(at, name)?.is_some() && !matches!(read(at, name), Ok(Some((file, _))) if known.contains(&Some(file))))
}

enum Opened {
    Link(Vec<u8>),
    File(Kind, Stat, File),
}

/// Opens a regular file or reads a link under exact name matching, enforcing `MAX_FILE`.
fn open_file(at: BorrowedFd, name: &str) -> Io<Option<Opened>> {
    let Some((What::File(kind), stat)) = stat(at, name)? else { return Ok(None) };
    if kind == Kind::Link {
        return match rustix::fs::readlinkat(at, name, vec![]) {
            Err(Errno::NOENT | Errno::INVAL) => Ok(None),
            target => Ok(Some(Opened::Link(target?.into_bytes()))),
        };
    }
    // Without NONBLOCK this would wait forever if a pipe had taken the file's place.
    let file = match rustix::fs::openat(at, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Err(Errno::NOENT | Errno::LOOP) => return Ok(None),
        file => file?,
    };
    let mode = rustix::fs::fstat(&file)?.st_mode;
    if FileType::from_raw_mode(mode as _) != FileType::RegularFile {
        return Ok(None);
    }
    if stat.size > MAX_FILE {
        return Err(Errno::FBIG);
    }
    Ok(Some(Opened::File(self::kind(mode), stat, File::from(file))))
}

/// Reads a file or link without hashing its content. `None` if there is no file or link under that name.
pub fn read_raw(at: BorrowedFd, name: &str) -> Io<Option<(Kind, Vec<u8>)>> {
    match open_file(at, name)? {
        None => Ok(None),
        Some(Opened::Link(data)) => Ok(Some((Kind::Link, data))),
        Some(Opened::File(kind, stat, file)) => {
            let mut data = Vec::with_capacity(stat.size as usize + 1);
            file.take(MAX_FILE + 1).read_to_end(&mut data).map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
            if data.len() as u64 > MAX_FILE {
                return Err(Errno::FBIG);
            }
            Ok(Some((kind, data)))
        }
    }
}

/// Reads up to `max` bytes of a file or link without hashing, while still enforcing `MAX_FILE`.
pub fn read_prefix(at: BorrowedFd, name: &str, max: usize) -> Io<Option<(Kind, Vec<u8>)>> {
    match open_file(at, name)? {
        None => Ok(None),
        Some(Opened::Link(mut data)) => {
            data.truncate(max);
            Ok(Some((Kind::Link, data)))
        }
        Some(Opened::File(kind, stat, mut file)) => {
            let cap = stat.size.min(max as u64) as usize;
            let mut data = Vec::with_capacity(cap);
            let mut buf = [0u8; 4096];
            while data.len() < max {
                let want = (max - data.len()).min(buf.len());
                match file.read(&mut buf[..want]) {
                    Ok(0) => break,
                    Ok(n) => {
                        if data.len() as u64 + n as u64 > MAX_FILE {
                            return Err(Errno::FBIG);
                        }
                        data.extend_from_slice(&buf[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(Errno::from_io_error(&e).unwrap_or(Errno::IO)),
                }
            }
            Ok(Some((kind, data)))
        }
    }
}

/// Streams a file or link into `buf`, stopping early when `visit` returns `false`.
pub fn read_chunks(at: BorrowedFd, name: &str, buf: &mut [u8], mut visit: impl FnMut(&[u8]) -> bool) -> Io<Option<Kind>> {
    match open_file(at, name)? {
        None => Ok(None),
        Some(Opened::Link(data)) => {
            _ = visit(&data);
            Ok(Some(Kind::Link))
        }
        Some(Opened::File(kind, _, mut file)) => {
            let mut total = 0u64;
            while !buf.is_empty() {
                match file.read(buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        total += n as u64;
                        if total > MAX_FILE {
                            return Err(Errno::FBIG);
                        }
                        if !visit(&buf[..n]) {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(Errno::from_io_error(&e).unwrap_or(Errno::IO)),
                }
            }
            Ok(Some(kind))
        }
    }
}

/// Reads a file. `None` if there is no file or link under that name.
pub fn read(at: BorrowedFd, name: &str) -> Io<Option<(FileRef, Vec<u8>)>> {
    Ok(read_raw(at, name)?.map(|(kind, data)| (FileRef { kind, hash: Hash::of(&data) }, data)))
}

/// Reads a file or link only if its content matches `expected`, skipping `stat` and extra EOF reads.
pub fn read_blob(at: BorrowedFd, name: &str, kind: Kind, expected: Hash) -> Io<Option<Vec<u8>>> {
    if kind == Kind::Link {
        match rustix::fs::readlinkat(at, name, vec![]) {
            Ok(target) => {
                let data = target.into_bytes();
                return Ok((Hash::of(&data) == expected).then_some(data));
            }
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::INVAL) => {}
            Err(e) => return Err(e),
        }
    }
    // Without NONBLOCK this would wait forever if a pipe had taken the file's place.
    let file = match rustix::fs::openat(at, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return match rustix::fs::readlinkat(at, name, vec![]) {
                Ok(target) => {
                    let data = target.into_bytes();
                    Ok((Hash::of(&data) == expected).then_some(data))
                }
                Err(Errno::NOENT | Errno::INVAL) => Ok(None),
                Err(e) => Err(e),
            };
        }
        file => file?,
    };
    let meta = rustix::fs::fstat(&file)?;
    if FileType::from_raw_mode(meta.st_mode as _) != FileType::RegularFile {
        return Ok(None);
    }
    let Ok(size) = u64::try_from(meta.st_size) else { return Ok(None) };
    if size > MAX_FILE {
        return Err(Errno::FBIG);
    }
    let mut data = vec![0u8; size as usize];
    let mut file = File::from(file);
    let mut read = 0;
    while read < data.len() {
        match file.read(&mut data[read..]) {
            Ok(0) => {
                data.truncate(read);
                return Ok((Hash::of(&data) == expected).then_some(data));
            }
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Errno::from_io_error(&e).unwrap_or(Errno::IO)),
        }
    }
    if Hash::of(&data) == expected {
        return Ok(Some(data));
    }
    // The file may have grown since `fstat`; read the rest up to `MAX_FILE`.
    let mut rest = file.take(MAX_FILE + 1 - read as u64);
    rest.read_to_end(&mut data).map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
    if data.len() as u64 > MAX_FILE {
        return Err(Errno::FBIG);
    }
    Ok((Hash::of(&data) == expected).then_some(data))
}

/// Makes a new file. Its time of change is one that no other write can have, not even in the same
/// moment, so an edit right after this never goes unnoticed. Says how the file looks now, but not
/// for links.
pub fn create(at: BorrowedFd, name: &str, kind: Kind, data: &[u8]) -> Result<Option<Stat>> {
    if kind == Kind::Link {
        if data.is_empty() || data.contains(&0) {
            fail!("bad_input", "A link leads to no possible place.");
        }
        rustix::fs::symlinkat(data, at, name)?;
        return Ok(None);
    }
    let mode = Mode::from_raw_mode(match kind {
        Kind::Executable => 0o777,
        Kind::Sealed => 0o600,
        _ => 0o666,
    });
    let mut file = File::from(rustix::fs::openat(at, name, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC, mode)?);
    file.write_all(data)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let now = Timespec { tv_sec: now.as_secs() as _, tv_nsec: now.subsec_nanos() as _ };
    rustix::fs::futimens(&file, &Timestamps { last_access: now, last_modification: now })?;
    Ok(Some(look_at(&rustix::fs::fstat(&file)?).1))
}

/// Moves something to where nothing is.
pub fn move_to(from: BorrowedFd, name: &str, to: BorrowedFd, new: &str) -> Io<()> {
    match rustix::fs::renameat_with(from, name, to, new, RenameFlags::NOREPLACE) {
        // Some file systems can't. Then a moment is left in which something could appear.
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => match rustix::fs::statat(to, new, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => rustix::fs::renameat(from, name, to, new),
            _ => Err(Errno::EXIST),
        },
        moved => moved,
    }
}

/// Lets two files change places, so there is no moment without one. False if the file system can't.
pub fn swap(a: BorrowedFd, name: &str, b: BorrowedFd, other: &str) -> Io<bool> {
    match rustix::fs::renameat_with(a, name, b, other, RenameFlags::EXCHANGE) {
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => Ok(false),
        swapped => swapped.map(|()| true),
    }
}

pub fn remove(at: BorrowedFd, name: impl Arg) -> Io<()> {
    match rustix::fs::unlinkat(at, name, AtFlags::empty()) {
        Err(Errno::NOENT) => Ok(()),
        gone => gone,
    }
}

/// Removes a directory if nothing is in it. Says whether it is gone.
pub fn remove_dir(at: BorrowedFd, name: impl Arg) -> bool {
    matches!(rustix::fs::unlinkat(at, name, AtFlags::REMOVEDIR), Ok(()) | Err(Errno::NOENT))
}

/// Maximum depth at which sibling subdirectories are removed in parallel.
const PARALLEL_DEPTH: usize = 6;

/// Removes everything that has this name, and doesn't mind if there is nothing. Somebody else may have
/// made it, with any number of directories in each other: this calls itself for each, and holds it
/// open. So what lies too deep is first moved to the top.
pub fn remove_all(at: BorrowedFd, name: impl Arg + Copy) -> Io<()> {
    let Some(top) = open_any(at, name, || Ok(()))? else {
        return remove_entry(at, name, || Ok(()));
    };
    while empty(top.as_fd(), top.as_fd(), 0, true)? {}
    drop(top);
    remove_empty_dir(at, name, || Ok(()))
}

/// Says whether something new is at the top now.
fn empty(dir: BorrowedFd, top: BorrowedFd, depth: usize, parallel: bool) -> Io<bool> {
    let unlocked = OnceLock::new();
    let unlock_self = || -> Io<()> { *unlocked.get_or_init(|| unlock_fd(dir)) };
    let entries = match names(dir) {
        Err(Errno::ACCESS | Errno::PERM) => {
            unlock_self()?;
            names(dir)?
        }
        entries => entries?,
    };
    let mut subdirs = Vec::new();
    for (name, may_be_dir) in entries {
        if may_be_dir {
            subdirs.push(name);
        } else {
            remove_entry(dir, &*name, unlock_self)?;
        }
    }
    if subdirs.is_empty() {
        return Ok(false);
    }
    if depth >= MOST_DIRS {
        return lift_subdirs(dir, top, subdirs, unlock_self);
    }
    if parallel && subdirs.len() >= 2 && depth < PARALLEL_DEPTH {
        // Once a level has enough branches to keep cores busy, stop nesting parallel fan-out to
        // avoid parent-directory lock contention and extra stack usage.
        let child_parallel = subdirs.len() < 8;
        empty_subdirs_parallel(dir, top, depth, child_parallel, subdirs, &unlocked)
    } else {
        empty_subdirs_serial(dir, top, depth, parallel, subdirs, unlock_self)
    }
}

fn empty_subdirs_serial(dir: BorrowedFd, top: BorrowedFd, depth: usize, parallel: bool, subdirs: Vec<CString>, unlock_self: impl Fn() -> Io<()>) -> Io<bool> {
    let mut moved = false;
    for name in subdirs {
        moved |= remove_subdir(dir, top, depth, parallel, &name, &unlock_self)?;
    }
    Ok(moved)
}

// Kept out of `empty`'s stack frame so deep single-chain trees fit in small thread stacks.
#[inline(never)]
fn empty_subdirs_parallel(dir: BorrowedFd, top: BorrowedFd, depth: usize, child_parallel: bool, subdirs: Vec<CString>, unlocked: &OnceLock<Io<()>>) -> Io<bool> {
    let unlock_self = || -> Io<()> { *unlocked.get_or_init(|| unlock_fd(dir)) };
    subdirs.into_par_iter().map(|name| remove_subdir(dir, top, depth, child_parallel, &name, unlock_self)).try_reduce(|| false, |a, b| Ok(a | b))
}

fn remove_subdir(dir: BorrowedFd, top: BorrowedFd, depth: usize, child_parallel: bool, name: &CString, unlock_self: impl Fn() -> Io<()>) -> Io<bool> {
    let Some(below) = open_any(dir, name.as_c_str(), &unlock_self)? else {
        remove_entry(dir, name.as_c_str(), &unlock_self)?;
        return Ok(false);
    };
    let moved = empty(below.as_fd(), top, depth + 1, child_parallel)?;
    drop(below);
    remove_empty_dir(dir, name.as_c_str(), &unlock_self)?;
    Ok(moved)
}

fn lift_subdirs(dir: BorrowedFd, top: BorrowedFd, subdirs: Vec<CString>, unlock_self: impl Fn() -> Io<()>) -> Io<bool> {
    let mut moved = false;
    for name in subdirs {
        let Some(below) = open_any(dir, name.as_c_str(), &unlock_self)? else {
            remove_entry(dir, name.as_c_str(), &unlock_self)?;
            continue;
        };
        drop(below);
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(|_| Errno::IO)?;
        let target = format!("{:x}", u64::from_le_bytes(random));
        if let Err(e) = rustix::fs::renameat(dir, name.as_c_str(), top, &target) {
            if matches!(e, Errno::ACCESS | Errno::PERM) {
                unlock_self()?;
                unlock_fd(top)?;
                unlock(dir, name.as_c_str());
                rustix::fs::renameat(dir, name.as_c_str(), top, &target)?;
            } else {
                return Err(e);
            }
        }
        moved = true;
    }
    Ok(moved)
}

fn remove_entry(dir: BorrowedFd, name: impl Arg + Copy, unlock_parent: impl FnOnce() -> Io<()>) -> Io<()> {
    match remove(dir, name) {
        Err(Errno::ACCESS | Errno::PERM) => {
            unlock_parent()?;
            unlock(dir, name);
            remove(dir, name)
        }
        done => done,
    }
}

fn remove_empty_dir(dir: BorrowedFd, name: impl Arg + Copy, unlock_parent: impl FnOnce() -> Io<()>) -> Io<()> {
    match rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(Errno::ACCESS | Errno::PERM) => {
            unlock_parent()?;
            unlock(dir, name);
            match rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => Ok(()),
                Err(Errno::NOTEMPTY | Errno::EXIST) => Err(Errno::NOTEMPTY),
                Err(e) => Err(e),
            }
        }
        Err(Errno::NOTEMPTY | Errno::EXIST) => Err(Errno::NOTEMPTY),
        Err(e) => Err(e),
    }
}

/// What is in a directory. [`list`] asks more, and on macOS somebody can forbid to ask it.
fn names(dir: BorrowedFd) -> Io<Vec<(CString, bool)>> {
    let entries = rustix::fs::Dir::read_from(dir)?.filter(|entry| !entry.as_ref().is_ok_and(|entry| matches!(entry.file_name().to_bytes(), b"." | b"..")));
    entries.map(|entry| entry.map(|entry| (entry.file_name().to_owned(), matches!(entry.file_type(), FileType::Directory | FileType::Unknown)))).collect()
}

/// Opens a directory, unlocking it only if the fast path is denied.
fn open_any(at: BorrowedFd, name: impl Arg + Copy, unlock_parent: impl FnOnce() -> Io<()>) -> Io<Option<OwnedFd>> {
    match open_dir(at, name) {
        Err(Errno::ACCESS | Errno::PERM) => {
            unlock_parent()?;
            unlock_and_open_dir(at, name)
        }
        dir => dir,
    }
}

/// Unlocks and opens a directory that refused normal opening.
fn unlock_and_open_dir(at: BorrowedFd, name: impl Arg + Copy) -> Io<Option<OwnedFd>> {
    unlock(at, name);
    let dir = match open_dir(at, name) {
        Err(Errno::ACCESS | Errno::PERM) => {
            #[cfg(target_os = "macos")]
            match rustix::fs::chmodat(at, name, Mode::RWXU, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return Ok(None),
                done => done?,
            }
            // Linux can't do that without following links, but it can hold a closed directory, and
            // this is a name for what is held.
            #[cfg(not(target_os = "macos"))]
            {
                use std::os::fd::AsRawFd;
                let held = match rustix::fs::openat(at, name, OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
                    Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return Ok(None),
                    held => held?,
                };
                rustix::fs::chmod(format!("/proc/self/fd/{}", held.as_raw_fd()), Mode::RWXU)?;
            }
            open_dir(at, name)?
        }
        dir => dir?,
    };
    if let Some(dir) = &dir {
        open_up(dir.as_fd())?;
    }
    Ok(dir)
}

#[cfg(target_os = "macos")]
const ACL_EXTENDED: libc::c_uint = 0x100;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn lchflags(path: *const libc::c_char, flags: u32) -> libc::c_int;
    fn acl_init(count: libc::c_int) -> *mut libc::c_void;
    fn acl_set_file(path: *const libc::c_char, kind: libc::c_uint, list: *mut libc::c_void) -> libc::c_int;
    fn acl_set_fd_np(fd: libc::c_int, list: *mut libc::c_void, kind: libc::c_uint) -> libc::c_int;
    fn acl_free(list: *mut libc::c_void) -> libc::c_int;
}

/// Clears flags, ACLs, and restrictive permissions on an already-open directory descriptor.
#[cfg(target_os = "macos")]
fn unlock_fd(dir: BorrowedFd) -> Io<()> {
    use rustix::fd::AsRawFd;
    // SAFETY: `dir` is an open directory descriptor, and the list is freed once.
    unsafe {
        libc::fchflags(dir.as_raw_fd(), 0);
        let nobody = acl_init(0);
        if !nobody.is_null() {
            acl_set_fd_np(dir.as_raw_fd(), nobody, ACL_EXTENDED);
            acl_free(nobody);
        }
    }
    open_up(dir)
}

#[cfg(not(target_os = "macos"))]
fn unlock_fd(dir: BorrowedFd) -> Io<()> {
    open_up(dir)
}

/// On macOS a file can be locked, or have a list of who may not remove it, and its owner is on it.
/// If this fails, so does whatever needs it.
#[cfg(target_os = "macos")]
fn unlock(at: BorrowedFd, name: impl Arg + Copy) {
    // Neither call takes an open directory, but each has a path by its number, whatever leads there.
    let Ok(path) = rustix::fs::fstat(at).and_then(|dir| {
        let mut path = format!("/.vol/{}/{}/", dir.st_dev, dir.st_ino).into_bytes();
        path.extend_from_slice(name.as_cow_c_str()?.to_bytes());
        CString::new(path).map_err(|_| Errno::INVAL)
    }) else {
        return;
    };
    // Links have no such list, and whose they lead to is none of our business. The list can forbid
    // even to ask what something is, but a link always says where it leads.
    let is_link = rustix::fs::readlinkat(at, name, vec![]).is_ok();
    // SAFETY: the text ends with a zero and lives until all have returned, and the list is freed once.
    unsafe {
        lchflags(path.as_ptr(), 0);
        let nobody = if is_link { std::ptr::null_mut() } else { acl_init(0) };
        if !nobody.is_null() {
            acl_set_file(path.as_ptr(), ACL_EXTENDED, nobody);
            acl_free(nobody);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn unlock(_: BorrowedFd, _: impl Arg + Copy) {}

/// Makes sure that its owner can work in a directory.
pub fn open_up(dir: BorrowedFd) -> Io<()> {
    let mode = Mode::from_raw_mode(rustix::fs::fstat(dir)?.st_mode);
    if mode.contains(Mode::RWXU) { Ok(()) } else { rustix::fs::fchmod(dir, mode | Mode::RWXU) }
}

/// False if something has that name already.
pub fn make_dir(at: BorrowedFd, name: &str) -> Io<bool> {
    match rustix::fs::mkdirat(at, name, Mode::from_raw_mode(0o777)) {
        Err(Errno::EXIST) => Ok(false),
        made => made.map(|()| true),
    }
}

/// Open directories on the way to a file. Files next to each other share them.
pub struct Way<'a> {
    root: BorrowedFd<'a>,
    open: Vec<(String, OwnedFd)>,
}

impl<'a> Way<'a> {
    pub fn new(root: BorrowedFd<'a>) -> Way<'a> {
        Way { root, open: vec![] }
    }

    /// The directory that a path lies in, and its name there. `None` if there is no such directory.
    /// No path leads up again, whoever it is from.
    pub fn to<'p>(&mut self, path: &'p str) -> Io<Option<(BorrowedFd<'_>, &'p str)>> {
        way_to(self.root, &mut self.open, path)
    }

    /// Makes the directories that a path lies in.
    pub fn make(&mut self, path: &str) -> Io<()> {
        for (end, _) in path.match_indices('/') {
            if self.to(&path[..=end])?.is_none()
                && let Some((dir, name)) = self.to(&path[..end])?
            {
                make_dir(dir, name)?;
            }
        }
        Ok(())
    }

    /// Something on the way was moved.
    pub fn forget(&mut self) {
        self.open.clear();
    }
}

/// Open directories kept across calls without holding a reference to the root.
#[derive(Default)]
pub struct WayCache {
    open: Vec<(String, OwnedFd)>,
}

impl WayCache {
    pub fn to<'a, 'p>(&'a mut self, root: BorrowedFd<'a>, path: &'p str) -> Io<Option<(BorrowedFd<'a>, &'p str)>> {
        way_to(root, &mut self.open, path)
    }

    /// Whether `path` shares at least the first cached directory.
    pub fn shares(&self, path: &str) -> bool {
        self.open.first().is_some_and(|(first, _)| path.strip_prefix(first.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }

    pub fn forget(&mut self) {
        self.open.clear();
    }
}

fn way_to<'a, 'p>(root: BorrowedFd<'a>, open: &'a mut Vec<(String, OwnedFd)>, path: &'p str) -> Io<Option<(BorrowedFd<'a>, &'p str)>> {
    if path.split('/').any(|part| matches!(part, "." | "..")) {
        return Ok(None);
    }
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parts = || above.split('/').filter(|part| !part.is_empty());
    let same = open.iter().zip(parts()).take_while(|((open, _), part)| open == part).count();
    open.truncate(same);
    for part in parts().skip(same) {
        let last = open.last().map_or(root, |(_, dir)| dir.as_fd());
        // Asking first, because "src" would open "Src" on a Mac.
        let Some((What::Dir, _)) = stat(last, part)? else { return Ok(None) };
        let Some(dir) = open_dir(last, part)? else { return Ok(None) };
        open.push((part.to_string(), dir));
    }
    Ok(Some((open.last().map_or(root, |(_, dir)| dir.as_fd()), name)))
}
