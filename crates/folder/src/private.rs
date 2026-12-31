//! What stays on this computer, whatever somebody else's `.gitignore` says.
//!
//! What lands is in everybody's directory a moment later, and the next scan sends what isn't ignored
//! any more. So a landed file must not be able to say that something of the person isn't: what looks
//! like a secret never goes along, and what was ignored until then is written down here first.

use crate::disk::{self, Way, What};
use crate::ignore::Ignore;
use crate::Own;
use knujia_core::objects::Kind;
use knujia_core::paths::{MOST_DIRS, fold_name, is_reserved_name, path_problem};
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::collections::{HashMap, HashSet};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::sync::Arc;

/// One path in each line. Whoever wants to share something deletes its line.
const LIST: &str = "private";

/// As far as we read it. With half of it, the other half would be sent.
const MOST: u64 = 64 << 20;

/// Whether something is a secret: by its name, or because a private key is in it.
pub fn is_secret(dir: BorrowedFd, name: &str) -> bool {
    let has_key = || matches!(disk::read(dir, name), Ok(Some((_, data))) if data.windows(16).any(|part| part == b"PRIVATE KEY-----"));
    let name = name.to_ascii_lowercase();
    match name.rsplit_once('.') {
        Some(("", "env")) | Some((_, "p12" | "pfx")) => true,
        Some((_, "pem" | "key")) => has_key(),
        Some((_, end)) => name.starts_with(".env.") && !["example", "sample", "template"].contains(&end),
        None => ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&&*name),
    }
}

/// The paths in the list, as `is_listed` wants them.
pub fn listed(own: &Own) -> Result<HashSet<String>> {
    let mut text = vec![];
    match own.file(LIST, OFlags::RDONLY) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        file => _ = file?.take(MOST + 1).read_to_end(&mut text)?,
    }
    if text.len() as u64 > MOST {
        return Err(Error::other(format!("the list \"{LIST}\" is too long")));
    }
    Ok(String::from_utf8_lossy(&text).lines().filter(|line| !line.is_empty()).map(|path| fold_name(path).into()).collect())
}

/// Somebody else can also land another spelling of a directory.
pub fn is_listed(list: &HashSet<String>, path: &str) -> bool {
    !list.is_empty() && list.contains(&*fold_name(path))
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

/// What the rules in `root` hide, and those that are about to come don't. `coming` says in which
/// directories another `.gitignore` waits in `new`, and where it only goes.
pub fn uncovered(root: BorrowedFd, new: BorrowedFd, coming: &HashMap<&str, bool>) -> rustix::io::Result<Vec<String>> {
    let mut out = vec![];
    if !coming.is_empty() {
        Walk { new: Way::new(new), coming, out: &mut out }.dir(root, "", &Ignore::defaults(), &Ignore::defaults(), 0)?;
    }
    Ok(out)
}

struct Walk<'a> {
    new: Way<'a>,
    coming: &'a HashMap<&'a str, bool>,
    out: &'a mut Vec<String>,
}

impl Walk<'_> {
    /// `path` is "" or ends with a slash.
    fn dir(&mut self, dir: BorrowedFd, path: &str, old: &Arc<Ignore>, new: &Arc<Ignore>, depth: usize) -> rustix::io::Result<()> {
        if !self.coming.keys().any(|at| at.starts_with(path) || path.starts_with(at)) {
            return Ok(());
        }
        let rules = |dir: BorrowedFd, name: &str| disk::read(dir, name).ok().flatten().filter(|(file, _)| file.kind != Kind::Link).map(|(_, text)| text);
        let is = rules(dir, ".gitignore");
        let comes = match self.coming.get(path) {
            Some(true) => self.new.to(&format!("{path}.gitignore"))?.and_then(|(dir, name)| rules(dir, name)),
            Some(false) => None,
            None => is.clone(),
        };
        let with = |above: &Arc<Ignore>, text: Option<Vec<u8>>| text.map_or_else(|| above.clone(), |text| above.with(path, &text));
        let (old, new) = (with(old, is), with(new, comes));
        for (name, what, _) in disk::list(dir)? {
            let Some(name) = String::from_utf8(name).ok().filter(|name| !is_reserved_name(name)) else { continue };
            let (path, is_dir) = (format!("{path}{name}"), what == What::Dir);
            if old.ignores(&path, is_dir) {
                if !new.ignores(&path, is_dir) {
                    self.out.push(path);
                }
            } else if is_dir
                && depth < MOST_DIRS
                && let Some(below) = disk::open_dir(dir, &name).or_else(|e| if e == Errno::ACCESS { Ok(None) } else { Err(e) })?
            {
                self.dir(below.as_fd(), &format!("{path}/"), &old, &new, depth + 1)?;
            }
        }
        Ok(())
    }
}

/// Takes the secrets out of a directory that was copied as a whole.
pub fn take_out(dir: BorrowedFd, name: &str) -> rustix::io::Result<()> {
    if is_secret(dir, name) {
        return disk::remove_all(dir, name);
    }
    let Some(inside) = disk::open_dir(dir, name)? else { return Ok(()) };
    for (name, ..) in disk::list(inside.as_fd())? {
        // Without a name that can be read, nobody knows what it is.
        match std::str::from_utf8(&name) {
            Ok(name) => take_out(inside.as_fd(), name)?,
            Err(_) => disk::remove_all(inside.as_fd(), &*name)?,
        }
    }
    Ok(())
}
