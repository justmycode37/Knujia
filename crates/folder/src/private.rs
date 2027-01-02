//! What stays on this computer, whatever somebody else's `.gitignore` says.
//!
//! What lands is in everybody's directory a moment later, and the next scan sends what isn't ignored
//! any more. So a landed file must not be able to say that something of the person isn't: what looks
//! like a secret never goes along, and what was ignored until then is written down here first.

use crate::disk::{self, Way, What};
use crate::ignore::Ignore;
use crate::seals::List;
use crate::Own;
use knujia_core::objects::Kind;
use knujia_core::paths::{self, MOST_DIRS, fold_name, is_reserved_name, path_problem};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::sync::Arc;

/// One path in each line. Whoever wants to share something deletes its line.
const LIST: &str = "private";

/// As far as we read it. With half of it, the other half would be sent.
const MOST: u64 = 64 << 20;

/// For something that isn't read anyway.
pub fn is_secret(dir: BorrowedFd, name: &str) -> bool {
    paths::is_secret(name) || is_private_key_file(dir, name)
}

const KEY_START: &[u8] = b"-----BEGIN ";
const KEY_END: &[u8; 16] = b"PRIVATE KEY-----";

/// Checks whether `name` in `dir` holds a private key without reading or hashing the whole file.
fn is_private_key_file(dir: BorrowedFd, name: &str) -> bool {
    if paths::can_hold_keys(name) {
        is_private_key_stream(dir, name)
    } else {
        is_private_key_first_line(dir, name)
    }
}

/// Maintains the last `N` bytes pushed into a fixed-size sliding window.
fn push_window<const N: usize>(buf: &mut [u8; N], len: &mut usize, bytes: &[u8]) {
    if bytes.len() >= N {
        buf.copy_from_slice(&bytes[bytes.len() - N..]);
        *len = N;
        return;
    }
    let drop = (*len + bytes.len()).saturating_sub(N);
    if drop > 0 {
        buf.copy_within(drop..*len, 0);
        *len -= drop;
    }
    buf[*len..*len + bytes.len()].copy_from_slice(bytes);
    *len += bytes.len();
}

#[inline(always)]
fn space_mask(w: u64) -> u64 {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    const SP: u64 = 0x2020_2020_2020_2020;
    let x = w ^ SP;
    x.wrapping_sub(LO) & !x & HI
}

#[inline(always)]
fn read_u64_le(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]])
}

#[inline(always)]
fn check_mask(haystack: &[u8], base: usize, mut mask: u64) -> bool {
    while mask != 0 {
        let j = base + (mask.trailing_zeros() >> 3) as usize;
        if haystack[j + 8] == b'K' && &haystack[j..j + 16] == KEY_END {
            return true;
        }
        mask &= mask - 1;
    }
    false
}

/// SWAR scan for `KEY_END` anchored on its internal space byte (`KEY_END[7] == b' '`), scanning
/// 32 bytes per iteration over base64 text where spaces never occur.
fn contains_key_end(haystack: &[u8]) -> bool {
    if haystack.len() < KEY_END.len() {
        return false;
    }
    let search = &haystack[7..haystack.len() - 8];
    let mut i = 0;
    while i + 32 <= search.len() {
        let m0 = space_mask(read_u64_le(&search[i..]));
        let m1 = space_mask(read_u64_le(&search[i + 8..]));
        let m2 = space_mask(read_u64_le(&search[i + 16..]));
        let m3 = space_mask(read_u64_le(&search[i + 24..]));
        if (m0 | m1 | m2 | m3) != 0
            && (check_mask(haystack, i, m0)
                || check_mask(haystack, i + 8, m1)
                || check_mask(haystack, i + 16, m2)
                || check_mask(haystack, i + 24, m3))
        {
            return true;
        }
        i += 32;
    }
    while i + 8 <= search.len() {
        let m = space_mask(read_u64_le(&search[i..]));
        if m != 0 && check_mask(haystack, i, m) {
            return true;
        }
        i += 8;
    }
    while i < search.len() {
        if search[i] == b' ' && haystack[i + 8] == b'K' && &haystack[i..i + 16] == KEY_END {
            return true;
        }
        i += 1;
    }
    false
}

thread_local! {
    static STREAM_BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Streams a `.pem`/`.key`/`.p8` file in reusable 128 KiB chunks looking for `PRIVATE KEY-----`.
fn is_private_key_stream(dir: BorrowedFd, name: &str) -> bool {
    const OVERLAP: usize = KEY_END.len() - 1;
    const CHUNK: usize = 128 << 10;
    STREAM_BUF.with(|cell| {
        let mut owned;
        let mut borrowed = cell.try_borrow_mut().ok();
        let buf = match borrowed.as_deref_mut() {
            Some(buf) => {
                if buf.is_empty() {
                    buf.resize(CHUNK, 0);
                }
                buf
            }
            None => {
                owned = vec![0u8; CHUNK];
                &mut owned
            }
        };
        let mut tail = [0u8; OVERLAP];
        let mut tail_len = 0usize;
        let mut found = false;
        let res = disk::read_chunks(dir, name, buf, |chunk| {
            if tail_len > 0 {
                let take = chunk.len().min(OVERLAP);
                let mut bridge = [0u8; OVERLAP * 2];
                bridge[..tail_len].copy_from_slice(&tail[..tail_len]);
                bridge[tail_len..tail_len + take].copy_from_slice(&chunk[..take]);
                if contains_key_end(&bridge[..tail_len + take]) {
                    found = true;
                    return false;
                }
            }
            if contains_key_end(chunk) {
                found = true;
                return false;
            }
            push_window(&mut tail, &mut tail_len, chunk);
            true
        });
        res.is_ok_and(|kind| kind.is_some()) && found
    })
}

/// Streams only the leading whitespace and first line of a non-key-extension file, exiting on the
/// first 512-byte chunk for almost all files.
fn is_private_key_first_line(dir: BorrowedFd, name: &str) -> bool {
    let mut buf = [0u8; 512];
    let mut started = false;
    let mut matched = 0usize;
    let mut failed = false;
    let mut committed = [0u8; 16];
    let mut committed_len = 0usize;
    let mut ws = [0u8; 16];
    let mut ws_len = 0usize;

    let res = disk::read_chunks(dir, name, &mut buf, |mut chunk| {
        if !started {
            chunk = chunk.trim_ascii_start();
            if chunk.is_empty() {
                return true;
            }
            started = true;
        }
        if matched < KEY_START.len() {
            let take = chunk.len().min(KEY_START.len() - matched);
            if chunk[..take] != KEY_START[matched..matched + take] {
                failed = true;
                return false;
            }
            matched += take;
            chunk = &chunk[take..];
            if matched < KEY_START.len() || chunk.is_empty() {
                return true;
            }
        }
        let line_end = chunk.iter().position(|&b| b == b'\n');
        let part = match line_end {
            Some(i) => &chunk[..i],
            None => chunk,
        };
        let trimmed = part.trim_ascii_end();
        if trimmed.is_empty() {
            push_window(&mut ws, &mut ws_len, part);
        } else {
            if trimmed.len() >= KEY_END.len() {
                push_window(&mut committed, &mut committed_len, trimmed);
            } else {
                if ws_len > 0 {
                    push_window(&mut committed, &mut committed_len, &ws[..ws_len]);
                }
                push_window(&mut committed, &mut committed_len, trimmed);
            }
            ws_len = 0;
            push_window(&mut ws, &mut ws_len, &part[trimmed.len()..]);
        }
        line_end.is_none()
    });

    res.is_ok_and(|kind| kind.is_some()) && !failed && matched == KEY_START.len() && committed_len == KEY_END.len() && &committed == KEY_END
}

/// The paths in the list, under what `is_listed` looks for. What the project has and this computer can't
/// open is among them: whatever lies there instead was never compared with it.
pub fn listed(own: &Own) -> knujia_core::Result<HashMap<String, String>> {
    let mut text = vec![];
    match own.file(LIST, OFlags::RDONLY) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        file => _ = file?.take(MOST + 1).read_to_end(&mut text)?,
    }
    if text.len() as u64 > MOST {
        return Err(Error::other(format!("the list \"{LIST}\" is too long")).into());
    }
    let text = String::from_utf8_lossy(&text);
    let sealed = List::read(own)?;
    Ok(text.lines().filter(|line| !line.is_empty()).chain(sealed.locked().map(String::as_str)).map(|path| (fold_name(path).into(), path.into())).collect())
}

/// Somebody else can also land another spelling of a directory.
pub fn is_listed(list: &HashMap<String, String>, path: &str) -> bool {
    !list.is_empty() && list.contains_key(&*fold_name(path))
}

/// Two may do this at the same time, and one that died may have left half a line.
pub fn add(own: &Own, paths: &[String]) -> Result<()> {
    // What can't be stored can't be sent either.
    let lines: String = paths.iter().filter(|path| path_problem(path).is_none()).map(|path| format!("\n{path}\n")).collect();
    if lines.is_empty() {
        return Ok(());
    }
    own.file(LIST, OFlags::WRONLY | OFlags::CREATE | OFlags::APPEND)?.write_all(lines.as_bytes())
}

/// Reads `.gitignore` from `dir`, ignoring symlinks and skipping SHA-256 hashing.
fn read_rules(dir: BorrowedFd, name: &str) -> rustix::io::Result<Option<Vec<u8>>> {
    Ok(disk::read_raw(dir, name)?.filter(|(kind, _)| *kind != Kind::Link).map(|(_, text)| text))
}

/// Whether any sorted key in `keys` is strictly deeper under `path` (`k.starts_with(path) && k != path`).
fn has_deeper_coming(keys: &[&str], path: &str) -> bool {
    let idx = keys.partition_point(|&k| k <= path);
    keys.get(idx).is_some_and(|k| k.starts_with(path))
}

/// Whether any sorted key in `keys` starts with `prefix + name + "/"`, without allocating.
fn has_child_coming(keys: &[&str], prefix: &str, name: &str) -> bool {
    let idx = keys.partition_point(|&k| {
        let Some(rest) = k.strip_prefix(prefix) else { return k < prefix };
        rest.strip_prefix(name).map_or(rest < name, |after| after < "/")
    });
    keys.get(idx).is_some_and(|k| {
        k.strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix(name))
            .is_some_and(|after| after.starts_with('/'))
    })
}

/// Collects the unique direct child directory names under `path` referenced by `keys`, or `None`
/// if any child name is non-ASCII (where macOS `stat` NFC-folding could differ from raw `list`).
fn direct_coming_children<'a>(keys: &[&'a str], path: &str) -> Option<Vec<&'a str>> {
    let start = keys.partition_point(|&k| k <= path);
    let mut children = Vec::new();
    let mut prev: Option<&str> = None;
    for &key in &keys[start..] {
        let Some(rest) = key.strip_prefix(path) else { break };
        let Some(slash) = rest.find('/') else { continue };
        let child = &rest[..slash];
        if child.is_empty() || prev == Some(child) {
            continue;
        }
        if !child.is_ascii() {
            return None;
        }
        prev = Some(child);
        children.push(child);
    }
    Some(children)
}

/// What the rules in `root` hide, and those that are about to come don't. `coming` says in which
/// directories another `.gitignore` waits in `new`, and where it only goes.
pub fn uncovered(root: BorrowedFd, new: BorrowedFd, coming: &HashMap<&str, bool>) -> rustix::io::Result<Vec<String>> {
    if coming.is_empty() {
        return Ok(vec![]);
    }
    let mut keys: Vec<&str> = coming.keys().copied().collect();
    keys.sort_unstable();
    // Pre-read incoming `.gitignore` files once so the parallel tree walk stays lock-free.
    let mut way = Way::new(new);
    let mut incoming: HashMap<&str, rustix::io::Result<Option<Vec<u8>>>> = HashMap::with_capacity(keys.len());
    for &path in &keys {
        if coming[path] {
            let loaded = way.to(&format!("{path}.gitignore")).and_then(|found| match found {
                Some((dir, name)) => read_rules(dir, name),
                None => Ok(None),
            });
            incoming.insert(path, loaded);
        }
    }
    let mut out = vec![];
    let defaults = Ignore::defaults();
    Walk { coming, keys, incoming }.dir(root, "", &defaults, &defaults, 0, &mut out)?;
    out.sort_unstable();
    Ok(out)
}

struct Walk<'a> {
    coming: &'a HashMap<&'a str, bool>,
    keys: Vec<&'a str>,
    incoming: HashMap<&'a str, rustix::io::Result<Option<Vec<u8>>>>,
}

impl Walk<'_> {
    /// `path` is "" or ends with a slash.
    fn dir(&self, dir: BorrowedFd, path: &str, old: &Arc<Ignore>, new: &Arc<Ignore>, depth: usize, out: &mut Vec<String>) -> rustix::io::Result<()> {
        let same_above = Arc::ptr_eq(old, new);
        let deeper = has_deeper_coming(&self.keys, path);
        let coming_at = self.coming.get(path).copied();
        if same_above && coming_at.is_none() && !deeper {
            return Ok(());
        }

        // Only pre-list when rules already differ above and `path` isn't itself in `coming`, so
        // localized or identical `.gitignore` updates skip listing untouched directories entirely.
        let (list, is) = if same_above || coming_at.is_some() {
            (None, read_rules(dir, ".gitignore")?)
        } else {
            let list = disk::list(dir)?;
            let has_ignore = list.iter().any(|(name, what, _)| name == b".gitignore" && matches!(what, What::File(kind) if *kind != Kind::Link));
            let is = if has_ignore { read_rules(dir, ".gitignore")? } else { None };
            (Some(list), is)
        };

        let comes = match coming_at {
            Some(true) => match self.incoming.get(path) {
                Some(Ok(bytes)) => bytes.as_deref(),
                Some(Err(e)) => return Err(*e),
                None => None,
            },
            Some(false) => None,
            None => is.as_deref(),
        };

        let (old, new) = if same_above && is.as_deref() == comes {
            if !deeper {
                return Ok(());
            }
            let next = match is.as_deref() {
                Some(text) => old.with(path, text),
                None => old.clone(),
            };
            (next.clone(), next)
        } else {
            let next_old = match is.as_deref() {
                Some(text) => old.with(path, text),
                None => old.clone(),
            };
            let next_new = match comes {
                Some(text) => new.with(path, text),
                None => new.clone(),
            };
            (next_old, next_new)
        };

        let same_here = Arc::ptr_eq(&old, &new);
        let mut subdirs = Vec::new();
        let mut buf = String::with_capacity(path.len() + 64);
        buf.push_str(path);

        if same_here {
            // Nothing directly in `dir` can be uncovered; only descend toward deeper `coming` keys.
            if depth < MOST_DIRS {
                if let Some(children) = direct_coming_children(&self.keys, path) {
                    for child in children {
                        if matches!(child, "." | "..") || is_reserved_name(child) {
                            continue;
                        }
                        buf.truncate(path.len());
                        buf.push_str(child);
                        if old.ignores(&buf, true) {
                            continue;
                        }
                        match disk::stat(dir, child) {
                            Ok(Some((What::Dir, _))) => subdirs.push(buf.clone()),
                            Ok(_) | Err(Errno::NAMETOOLONG | Errno::INVAL) => {}
                            Err(e) => return Err(e),
                        }
                    }
                } else {
                    let list = match list {
                        Some(list) => list,
                        None => disk::list(dir)?,
                    };
                    for (raw, what, _) in list {
                        if what != What::Dir {
                            continue;
                        }
                        let Ok(name) = std::str::from_utf8(&raw) else { continue };
                        if !has_child_coming(&self.keys, path, name) || is_reserved_name(name) {
                            continue;
                        }
                        buf.truncate(path.len());
                        buf.push_str(name);
                        if !old.ignores(&buf, true) {
                            subdirs.push(buf.clone());
                        }
                    }
                }
            }
        } else {
            let list = match list {
                Some(list) => list,
                None => disk::list(dir)?,
            };
            for (raw, what, _) in list {
                let Ok(name) = std::str::from_utf8(&raw) else { continue };
                if is_reserved_name(name) {
                    continue;
                }
                let is_dir = what == What::Dir;
                buf.truncate(path.len());
                buf.push_str(name);
                if old.ignores(&buf, is_dir) {
                    // A `.env` travels anyway.
                    if !new.ignores(&buf, is_dir) && (is_dir || !paths::is_env(&buf)) {
                        out.push(buf.clone());
                    }
                } else if is_dir && depth < MOST_DIRS {
                    subdirs.push(buf.clone());
                }
            }
        }

        if subdirs.len() <= 1 {
            for entry_path in subdirs {
                self.enter(dir, path.len(), entry_path, &old, &new, depth, out)?;
            }
        } else {
            let results: rustix::io::Result<Vec<Vec<String>>> = subdirs
                .into_par_iter()
                .map(|entry_path| {
                    let mut sub_out = Vec::new();
                    self.enter(dir, path.len(), entry_path, &old, &new, depth, &mut sub_out)?;
                    Ok(sub_out)
                })
                .collect();
            for sub in results? {
                out.extend(sub);
            }
        }
        Ok(())
    }

    fn enter(&self, dir: BorrowedFd, parent_len: usize, mut entry_path: String, old: &Arc<Ignore>, new: &Arc<Ignore>, depth: usize, out: &mut Vec<String>) -> rustix::io::Result<()> {
        let looked = match disk::open_dir(dir, &entry_path[parent_len..]) {
            Ok(Some(below)) => {
                entry_path.push('/');
                let res = self.dir(below.as_fd(), &entry_path, old, new, depth + 1, out);
                entry_path.pop();
                res
            }
            other => other.map(drop),
        };
        match looked {
            Err(e @ (Errno::MFILE | Errno::NFILE | Errno::NOMEM)) => Err(e),
            // It may open again, and by then nobody knows any more what was ignored in it.
            Err(_) => {
                out.push(entry_path);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::MAX_FILE;
    use std::fs::{self, File};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    /// Verbatim reference copy of original `private::is_secret`.
    fn ref_is_secret(dir: BorrowedFd, name: &str) -> bool {
        paths::is_secret(name) || matches!(disk::read(dir, name), Ok(Some((_, data))) if paths::is_private_key(name, &data))
    }

    /// Verbatim reference copy of original `private::uncovered`.
    fn ref_uncovered(root: BorrowedFd, new: BorrowedFd, coming: &HashMap<&str, bool>) -> rustix::io::Result<Vec<String>> {
        let mut out = vec![];
        if !coming.is_empty() {
            RefWalk { new: Way::new(new), coming, out: &mut out }.dir(root, "", &Ignore::defaults(), &Ignore::defaults(), 0)?;
        }
        Ok(out)
    }

    struct RefWalk<'a> {
        new: Way<'a>,
        coming: &'a HashMap<&'a str, bool>,
        out: &'a mut Vec<String>,
    }

    impl RefWalk<'_> {
        fn dir(&mut self, dir: BorrowedFd, path: &str, old: &Arc<Ignore>, new: &Arc<Ignore>, depth: usize) -> rustix::io::Result<()> {
            if !self.coming.keys().any(|at| at.starts_with(path) || path.starts_with(at)) {
                return Ok(());
            }
            let rules = |dir: BorrowedFd, name: &str| Ok::<_, Errno>(disk::read(dir, name)?.filter(|(file, _)| file.kind != Kind::Link).map(|(_, text)| text));
            let is = rules(dir, ".gitignore")?;
            let comes = match self.coming.get(path) {
                Some(true) => match self.new.to(&format!("{path}.gitignore"))? {
                    Some((dir, name)) => rules(dir, name)?,
                    None => None,
                },
                Some(false) => None,
                None => is.clone(),
            };
            let with = |above: &Arc<Ignore>, text: Option<Vec<u8>>| text.map_or_else(|| above.clone(), |text| above.with(path, &text));
            let (old, new) = (with(old, is), with(new, comes));
            for (name, what, _) in disk::list(dir)? {
                let Some(name) = String::from_utf8(name).ok().filter(|name| !is_reserved_name(name)) else { continue };
                let (path, is_dir) = (format!("{path}{name}"), what == What::Dir);
                if old.ignores(&path, is_dir) {
                    if !new.ignores(&path, is_dir) && (is_dir || !paths::is_env(&path)) {
                        self.out.push(path);
                    }
                } else if is_dir && depth < MOST_DIRS {
                    let looked = match disk::open_dir(dir, &name) {
                        Ok(Some(below)) => self.dir(below.as_fd(), &format!("{path}/"), &old, &new, depth + 1),
                        other => other.map(drop),
                    };
                    match looked {
                        Err(e @ (Errno::MFILE | Errno::NFILE | Errno::NOMEM)) => return Err(e),
                        Err(_) => self.out.push(path),
                        Ok(()) => {}
                    }
                }
            }
            Ok(())
        }
    }

    struct RestoreMode(PathBuf, u32);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
        }
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn is_secret_matches_reference_across_all_file_types_and_key_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Non-key files and PEM first-line edge cases.
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty.txt", vec![]),
            ("plain.txt", b"hello world\nnot a key\n".to_vec()),
            ("binary.bin", vec![0u8, 1, 2, 0xff, b'-', b'\n']),
            ("cert.txt", b"-----BEGIN CERTIFICATE-----\nMIIBIjAN\n".to_vec()),
            ("second_line.txt", b"comment\n-----BEGIN PRIVATE KEY-----\nbody\n".to_vec()),
            ("exact_key.txt", b"-----BEGIN PRIVATE KEY-----".to_vec()),
            ("rsa_key.txt", b"-----BEGIN RSA PRIVATE KEY-----\nMIIE\n".to_vec()),
            ("crlf_key.txt", b"-----BEGIN EC PRIVATE KEY----- \t\x0c\r\nMIIE\n".to_vec()),
            ("leading_ws_key.txt", [vec![b' '; 2048], vec![b'\n'; 1500], vec![b'\t'; 1000], b"\r\x0c-----BEGIN OPENSSH PRIVATE KEY-----\n".to_vec()].concat()),
            ("leading_vtab.txt", b"\x0b-----BEGIN PRIVATE KEY-----\n".to_vec()),
            ("inner_vtab.txt", b"-----BEGIN \x0bPRIVATE KEY-----\n".to_vec()),
            ("trailing_ws_long_ok.txt", [b"-----BEGIN PRIVATE KEY-----".as_slice(), &vec![b' '; 10_000], b"\nbody".as_slice()].concat()),
            ("trailing_ws_long_bad.txt", [b"-----BEGIN PRIVATE KEY-----".as_slice(), &vec![b' '; 10_000], b"x\n".as_slice()].concat()),
            ("long_first_line_ok.txt", [b"-----BEGIN ".as_slice(), &vec![b'A'; 10_000], b" PRIVATE KEY-----\r\n".as_slice()].concat()),
            ("long_first_line_bad.txt", [b"-----BEGIN ".as_slice(), &vec![b'A'; 10_000], b" PUBLIC KEY-----\r\n".as_slice()].concat()),
            ("tab_in_end.txt", b"-----BEGIN PRIVATE\tKEY-----\n".to_vec()),
            ("short_end.txt", b"-----BEGIN PRIVATE KEY----\n".to_vec()),
            ("begin_only.txt", b"-----BEGIN \n".to_vec()),
            ("begin_ws_eof.txt", b"-----BEGIN    \t\r".to_vec()),
            ("double_space.txt", b"-----BEGIN  PRIVATE KEY-----".to_vec()),
            ("only_ws.txt", vec![b' '; 10_000]),
            // Chunk-boundary (512 & 4096) straddling for first-line streaming.
            ("chunk_split_start_512.txt", [vec![b' '; 507], b"-----BEGIN PRIVATE KEY-----\n".to_vec()].concat()),
            ("chunk_split_space_512.txt", [b"-----BEGIN ".as_slice(), &vec![b'A'; 494], b"PRIVATE KEY-----\n".as_slice()].concat()),
            ("chunk_split_start.txt", [vec![b' '; 4091], b"-----BEGIN PRIVATE KEY-----\n".to_vec()].concat()),
            ("chunk_exact_start.txt", [vec![b' '; 4085], b"-----BEGIN PRIVATE KEY-----".to_vec()].concat()),
            ("chunk_split_space.txt", [b"-----BEGIN ".as_slice(), &vec![b'A'; 4078], b"PRIVATE KEY-----\n".as_slice()].concat()),
            ("chunk_split_crlf.txt", [b"-----BEGIN ".as_slice(), &vec![b'A'; 4068], b"PRIVATE KEY-----\r\n".as_slice()].concat()),
            // Large 8 MiB non-key and large 8 MiB key file.
            ("large_8mb_plain.bin", b"0123456789abcdef".repeat(512 * 1024)),
            ("large_8mb_key.txt", [b"  \n-----BEGIN RSA PRIVATE KEY-----\n".as_slice(), &vec![b'A'; 8 * 1024 * 1024]].concat()),
            // Secret by name.
            (".env", b"FOO=bar\n".to_vec()),
            (".env.local", b"FOO=bar\n".to_vec()),
            ("id_rsa", b"not pem content\n".to_vec()),
            ("bundle.p12", b"binary".to_vec()),
            // Case-sensitivity test target.
            ("README", b"-----BEGIN PRIVATE KEY-----\n".to_vec()),
            // `.pem`, `.key`, `.p8` (including uppercase extensions).
            ("empty.pem", vec![]),
            ("no_key.pem", b"-----BEGIN CERTIFICATE-----\n".repeat(4096)),
            ("mid_key.pem", [b"-----BEGIN CERTIFICATE-----\n".repeat(100), b"-----BEGIN PRIVATE KEY-----\n".to_vec(), b"tail\n".to_vec()].concat()),
            ("dashes.key", [vec![b'-'; 70_000], b"PRIVATE KEY-----".to_vec()].concat()),
            ("almost.p8", [vec![b'-'; 40_000], b"PRIVATE KEY----".to_vec()].concat()),
            ("upper.PEM", b"header\n-----BEGIN EC PRIVATE KEY-----\n".to_vec()),
            ("mixed.Key", b"no secret here\n".to_vec()),
            ("upper.P8", b"prefix PRIVATE KEY----- suffix".to_vec()),
        ];

        // Boundary-straddling `.pem` files around 512 B, 4 KiB, 16 KiB, 32 KiB, 64 KiB, and 128 KiB chunk sizes.
        let mut boundary_names = Vec::new();
        for base in [512usize, 4096, 16384, 32768, 65536, 131072] {
            for delta in 1usize..=16 {
                let offset = base - delta;
                let name = format!("boundary_{base}_{delta}.pem");
                let mut data = vec![b'X'; offset];
                data.extend_from_slice(b"PRIVATE KEY-----");
                data.extend_from_slice(b"tail");
                fs::write(root.join(&name), &data).unwrap();
                boundary_names.push(name);
            }
        }

        for (name, data) in &cases {
            fs::write(root.join(name), data).unwrap();
        }

        // Files > MAX_FILE (sparse, fast on APFS/ext4/tmpfs).
        for name in ["over_max_plain.txt", "over_max_key.pem"] {
            let mut f = File::create(root.join(name)).unwrap();
            f.write_all(b"-----BEGIN PRIVATE KEY-----\n").unwrap();
            f.set_len(MAX_FILE + 1).unwrap();
        }

        // Symlinks: to a secret file (normal target string), target string containing key, dangling.
        symlink("rsa_key.txt", root.join("link_to_key.txt")).unwrap();
        symlink("-----BEGIN PRIVATE KEY-----", root.join("link_with_key_target.txt")).unwrap();
        symlink("foo/PRIVATE KEY-----", root.join("link_with_key_target.pem")).unwrap();
        symlink("does_not_exist", root.join("dangling.pem")).unwrap();

        // Directory and Unix domain socket (`What::Other`).
        fs::create_dir(root.join("subdir.pem")).unwrap();
        let _sock = UnixListener::bind(root.join("sock.pem")).unwrap();

        let fd = disk::open_root(root).unwrap();
        let mut names: Vec<String> = vec![
            "empty.txt", "plain.txt", "binary.bin", "cert.txt", "second_line.txt", "exact_key.txt", "rsa_key.txt",
            "crlf_key.txt", "leading_ws_key.txt", "leading_vtab.txt", "inner_vtab.txt", "trailing_ws_long_ok.txt",
            "trailing_ws_long_bad.txt", "long_first_line_ok.txt", "long_first_line_bad.txt", "tab_in_end.txt",
            "short_end.txt", "begin_only.txt", "begin_ws_eof.txt", "double_space.txt", "only_ws.txt",
            "chunk_split_start_512.txt", "chunk_split_space_512.txt",
            "chunk_split_start.txt", "chunk_exact_start.txt", "chunk_split_space.txt", "chunk_split_crlf.txt",
            "large_8mb_plain.bin", "large_8mb_key.txt", ".env", ".env.local", "id_rsa", "bundle.p12",
            "README", "readme", "empty.pem", "no_key.pem", "mid_key.pem", "dashes.key", "almost.p8",
            "upper.PEM", "mixed.Key", "upper.P8", "over_max_plain.txt", "over_max_key.pem",
            "link_to_key.txt", "link_with_key_target.txt", "link_with_key_target.pem", "dangling.pem",
            "subdir.pem", "sock.pem", "missing.txt", "missing.pem",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        names.extend(boundary_names);

        for name in &names {
            let actual = is_secret(fd.as_fd(), name);
            let expected = ref_is_secret(fd.as_fd(), name);
            assert_eq!(actual, expected, "mismatch for {name}");
        }
        // Explicit spot checks for critical invariants.
        assert!(is_secret(fd.as_fd(), "README"));
        assert!(!is_secret(fd.as_fd(), "readme"));
        assert!(!is_secret(fd.as_fd(), "over_max_plain.txt"));
        assert!(!is_secret(fd.as_fd(), "over_max_key.pem"));
        assert!(!is_secret(fd.as_fd(), "link_to_key.txt"));
        assert!(is_secret(fd.as_fd(), "link_with_key_target.txt"));
        assert!(is_secret(fd.as_fd(), "link_with_key_target.pem"));
        assert!(!is_secret(fd.as_fd(), "sock.pem"));
    }

    #[test]
    fn uncovered_matches_reference_across_nested_identical_env_unreadable_and_random_trees() {
        // 1. Nested changes, .env exception, symlink .gitignore, reserved dirs, identical no-op.
        let root_dir = tempfile::tempdir().unwrap();
        let new_dir = tempfile::tempdir().unwrap();
        let r = root_dir.path();
        let n = new_dir.path();

        for p in [
            "a.log", ".env", ".env.local", "sub/b.log", "sub/c.tmp", "sub/deep/d.log",
            "other/x.log", "keep/y.log", ".git/z.log", ".knujia/k.log",
        ] {
            let full = r.join(p);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, "data").unwrap();
        }
        fs::create_dir_all(r.join("env_dir/.env")).unwrap();
        fs::write(r.join(".gitignore"), "*.log\n.env\n.env.local\nenv_dir/.env/\n").unwrap();
        fs::write(r.join("sub/.gitignore"), "*.tmp\n").unwrap();
        symlink("target_rules", r.join("other/.gitignore")).unwrap();

        let root_fd = disk::open_root(r).unwrap();
        let new_fd = disk::open_root(n).unwrap();

        // Case A: root .gitignore loosened, sub/.gitignore re-ignores *.log.
        fs::write(n.join(".gitignore"), "").unwrap();
        fs::create_dir_all(n.join("sub")).unwrap();
        fs::write(n.join("sub/.gitignore"), "*.log\n").unwrap();
        let coming_a = HashMap::from([("", true), ("sub/", true)]);
        assert_eq!(
            sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_a).unwrap()),
            sorted(ref_uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_a).unwrap()),
        );

        // Case B: nested .gitignore deleted (`Some(false)`).
        let coming_b = HashMap::from([("sub/", false)]);
        assert_eq!(
            sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_b).unwrap()),
            sorted(ref_uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_b).unwrap()),
        );

        // Case C: identical root .gitignore no-op.
        fs::write(n.join(".gitignore"), "*.log\n.env\n.env.local\nenv_dir/.env/\n").unwrap();
        let coming_c = HashMap::from([("", true)]);
        assert_eq!(
            sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_c).unwrap()),
            sorted(ref_uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_c).unwrap()),
        );
        assert!(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_c).unwrap().is_empty());

        // Case D: unreadable directory and unreadable .gitignore when rules change.
        fs::create_dir_all(r.join("locked_dir")).unwrap();
        fs::write(r.join("locked_dir/secret.log"), "x").unwrap();
        fs::create_dir_all(r.join("locked_rules")).unwrap();
        fs::write(r.join("locked_rules/.gitignore"), "mine\n").unwrap();
        fs::write(r.join("locked_rules/mine"), "x").unwrap();
        fs::write(n.join(".gitignore"), "").unwrap();
        {
            let _g1 = RestoreMode(r.join("locked_dir"), 0o700);
            let _g2 = RestoreMode(r.join("locked_rules/.gitignore"), 0o600);
            fs::set_permissions(r.join("locked_dir"), fs::Permissions::from_mode(0o000)).unwrap();
            fs::set_permissions(r.join("locked_rules/.gitignore"), fs::Permissions::from_mode(0o000)).unwrap();
            let coming_d = HashMap::from([("", true)]);
            let got = sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_d).unwrap());
            let want = sorted(ref_uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_d).unwrap());
            assert_eq!(got, want);
            assert!(got.contains(&"locked_dir".to_string()));
            assert!(got.contains(&"locked_rules".to_string()));

            // Nested coming targeting inside the unreadable dir must also mark it private.
            let coming_nested_locked = HashMap::from([("locked_dir/inner/", true)]);
            let got_locked = sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_nested_locked).unwrap());
            assert_eq!(got_locked, vec!["locked_dir".to_string()]);
        }

        // Case D2: non-ASCII dir, prefix-adjacent sibling dirs, ignored dir, file-as-dir, missing dir.
        for p in ["ä/sub/hide.tmp", "a-b/x.tmp", "a/c/y.tmp", "a0/z.tmp", "ignored_dir/sub/w.tmp"] {
            let full = r.join(p);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, "data").unwrap();
        }
        fs::write(r.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
        for d in ["ä/sub", "a-b", "a/c", "a0", "ignored_dir/sub"] {
            fs::write(r.join(d).join(".gitignore"), "*.tmp\n").unwrap();
            fs::create_dir_all(n.join(d)).unwrap();
            fs::write(n.join(d).join(".gitignore"), "").unwrap();
        }
        let coming_d2 = HashMap::from([
            ("ä/sub/", true),
            ("a-b/", true),
            ("a/c/", true),
            ("a0/", true),
            ("ignored_dir/sub/", true),
            ("a.log/sub/", true),
            ("missing/sub/", true),
        ]);
        assert_eq!(
            sorted(uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_d2).unwrap()),
            sorted(ref_uncovered(root_fd.as_fd(), new_fd.as_fd(), &coming_d2).unwrap()),
        );

        // Case E: randomized differential test with deterministic seed.
        let seed: u64 = 0x51a7_9e3b_c4d2_10f8;
        let mut rng = seed;
        let mut next = || -> u64 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let rule_pool = ["", "*.log\n", "*.tmp\n", "gen/\n", "*.log\n!keep.log\n", ".env\n.env.local\n", "*\n!*.rs\n"];
        let file_pool = ["a.log", "keep.log", "b.tmp", "main.rs", ".env", ".env.local"];

        for trial in 0..20 {
            let td_r = tempfile::tempdir().unwrap();
            let td_n = tempfile::tempdir().unwrap();
            let mut dirs = vec![String::new()];
            for i in 0..12 {
                let parent = dirs[(next() as usize) % dirs.len()].clone();
                let name = if i % 4 == 0 { "gen".to_string() } else { format!("d{i}") };
                let rel = format!("{parent}{name}/");
                if !dirs.contains(&rel) {
                    fs::create_dir_all(td_r.path().join(&rel)).unwrap();
                    dirs.push(rel);
                }
            }
            for d in &dirs {
                for &f in &file_pool {
                    if next().is_multiple_of(2) {
                        fs::write(td_r.path().join(d).join(f), "x").unwrap();
                    }
                }
                if next() % 3 == 0 {
                    let rule = rule_pool[(next() as usize) % rule_pool.len()];
                    fs::write(td_r.path().join(d).join(".gitignore"), rule).unwrap();
                }
            }
            let mut coming_owned: Vec<(String, bool)> = Vec::new();
            for d in &dirs {
                match next() % 4 {
                    0 => {
                        let new_path = td_n.path().join(d).join(".gitignore");
                        fs::create_dir_all(new_path.parent().unwrap()).unwrap();
                        let rule = rule_pool[(next() as usize) % rule_pool.len()];
                        fs::write(new_path, rule).unwrap();
                        coming_owned.push((d.clone(), true));
                    }
                    1 => coming_owned.push((d.clone(), false)),
                    _ => {}
                }
            }
            let coming: HashMap<&str, bool> = coming_owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            let rfd = disk::open_root(td_r.path()).unwrap();
            let nfd = disk::open_root(td_n.path()).unwrap();
            let got = sorted(uncovered(rfd.as_fd(), nfd.as_fd(), &coming).unwrap());
            let want = sorted(ref_uncovered(rfd.as_fd(), nfd.as_fd(), &coming).unwrap());
            assert_eq!(got, want, "seed={seed:#x} trial={trial} coming={coming:?}");
        }
    }
}
