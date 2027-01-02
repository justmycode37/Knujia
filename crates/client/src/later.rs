//! What an agent has asked for while the hub was away, in the order in which it did, with the files as they
//! were. It lies in the agent's directory, so it is still there when the agent is gone and the computer was
//! started again. Everything here needs the directory's lock, or two would write the same number.

use crate::connection::is_id;
use knujia_core::objects::MAX_FILE;
use knujia_core::wire::Request;
use knujia_core::{Hash, Result, err};
use knujia_folder::Own;
use rustix::fs::OFlags;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PLACE: &str = ".knujia/desk/later";
/// In front of what a call names as proof, or to show: its id, and the hash. No list of files has it.
const NAMED: &str = "named-";
/// In front of what was a call and can't be read any more.
const ASIDE: &str = "unread-";
/// Whoever has asked for more than this needs the hub.
const MOST_CALLS: usize = 1000;
/// No call takes this long.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const DAY_NANOS: i64 = (DAY.as_secs() as i64) * 1_000_000_000;

pub struct Later {
    root: PathBuf,
}

/// A snapshot of what waits in `later/`, holding one directory handle so replaying queued calls
/// lists the directory once and avoids re-opening it per file.
pub struct Queued {
    own: Option<Own>,
    calls: Vec<String>,
    kept: HashMap<String, HashSet<String>>,
    named: HashMap<String, Vec<String>>,
    named_by_hash: HashMap<Hash, HashSet<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct Kept {
    pub command: String,
    pub request: Request,
}

impl Later {
    pub fn new(root: &Path) -> Later {
        Later { root: root.into() }
    }

    fn own(&self) -> io::Result<Option<Own>> {
        match Own::open(&self.root, PLACE.as_ref()) {
            Err(Errno::NOENT) => Ok(None),
            own => Ok(Some(own?)),
        }
    }

    fn all(&self) -> io::Result<Vec<String>> {
        self.own()?.map_or(Ok(vec![]), |own| own.names())
    }

    /// The calls, oldest first.
    #[cfg(test)]
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = self.all()?.into_iter().filter(|name| parts(name).is_some()).collect();
        names.sort_unstable();
        Ok(names)
    }

    /// Lists the queued calls and any `named-*` attachments once for replaying under the directory lock.
    pub fn queued(&self) -> Result<Queued> {
        let Some(own) = self.own()? else {
            return Ok(Queued { own: None, calls: vec![], kept: HashMap::new(), named: HashMap::new(), named_by_hash: HashMap::new() });
        };
        let mut calls = vec![];
        let mut kept: HashMap<String, HashSet<String>> = HashMap::new();
        let mut named: HashMap<String, Vec<String>> = HashMap::new();
        let mut named_by_hash: HashMap<Hash, HashSet<String>> = HashMap::new();
        for entry in own.names()? {
            if let Some((_, id)) = parts(&entry) {
                kept.entry(id.to_string()).or_default().insert(entry.clone());
                calls.push(entry);
            } else if let Some(rest) = entry.strip_prefix(NAMED) {
                if let Some((id, _)) = rest.split_once('-')
                    && is_id(id)
                {
                    named.entry(id.to_string()).or_default().push(entry.clone());
                }
                if let Some(hash) = named_hash(&entry) {
                    named_by_hash.entry(hash).or_default().insert(entry);
                }
            }
        }
        calls.sort_unstable();
        Ok(Queued { own: Some(own), calls, kept, named, named_by_hash })
    }

    /// If nobody can tell, something may be there.
    pub fn is_empty(&self) -> bool {
        self.all().is_ok_and(|all| !all.iter().any(|name| parts(name).is_some()))
    }

    /// The call comes last, so whatever is there of it is whole, and it is on the disk before anybody hears of it.
    pub fn add(&self, id: &str, kept: &Kept, hashes: &HashSet<Hash>, read: impl Fn(Hash) -> Result<Arc<[u8]>>) -> Result<()> {
        let own = Own::make(&self.root, PLACE.as_ref())?;
        let there: HashSet<String> = own.names()?.into_iter().collect();
        let numbers: Vec<u64> = there.iter().filter_map(|name| parts(name)).map(|(number, _)| number).collect();
        if numbers.len() >= MOST_CALLS {
            return Err(err!("too_many", "{MOST_CALLS} calls wait here for the hub already, and no more are kept.").status(429).next("Go on in this directory. When the hub is back, land once for all of it."));
        }
        for hash in hashes {
            let name = hash.to_string();
            // The one before had most of them already.
            if !there.contains(&name) {
                own.write_through(&name, &read(*hash)?)?;
            }
        }
        let last = numbers.into_iter().max();
        let number = last.unwrap_or(0).saturating_add(1);
        own.write_through(&format!("{number:020}-{id}"), &serde_json::to_vec(kept)?)?;
        self.sync(&own, last.is_none())
    }

    fn sync(&self, own: &Own, is_new: bool) -> Result<()> {
        if let Some(above) = Path::new(PLACE).parent().filter(|_| is_new) {
            Own::open(&self.root, above)?.sync()?;
        }
        Ok(own.sync()?)
    }

    /// The id it was asked with, and the call. Nothing if that is no call: an agent can put anything there. It is an
    /// error if it can't be read right now.
    #[cfg(test)]
    pub fn read(&self, name: &str) -> Result<Option<(String, Kept)>> {
        if parts(name).is_none() {
            return Ok(None);
        }
        let Some(own) = self.own()? else { return Ok(None) };
        read_in(&own, name)
    }

    /// Another call may have named the same, and its copy is as good.
    pub fn content(&self, hash: Hash) -> Result<Arc<[u8]>> {
        let Some(own) = self.own()? else { return Err(file_gone(hash)) };
        let name = hash.to_string();
        let mut unreadable = None;
        if let Some(data) = read_matching(&own, &name, hash, &mut unreadable) {
            return Ok(data);
        }
        // Only scan the directory if the direct `<hash>` file was absent, invalid, or unreadable.
        for copy in own.names()?.iter().filter(|copy| copy.starts_with(NAMED) && copy.ends_with(&name)) {
            if let Some(data) = read_matching(&own, copy, hash, &mut unreadable) {
                return Ok(data);
            }
        }
        Err(unreadable.map_or_else(|| file_gone(hash), Into::into))
    }

    /// The hub has it.
    pub fn remove(&self, name: &str) {
        if let Ok(Some(own)) = self.own() {
            own.remove(name);
        }
    }

    /// After the last call nobody needs the contents either. What a call names that isn't kept is only left if its
    /// program has ended in the middle.
    pub fn clear(&self) {
        let Ok(Some(own)) = self.own() else { return };
        let Ok(all) = own.written() else { return };
        if all.iter().any(|(_, name)| parts(name).is_some()) {
            return;
        }
        let cutoff = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|now| i64::try_from(now.as_nanos()).ok())
            .map(|now| now.saturating_sub(DAY_NANOS));
        for (at, name) in &all {
            if !name.starts_with(ASIDE) && (!name.starts_with(NAMED) || cutoff.is_some_and(|cutoff| *at < cutoff)) {
                own.remove(name);
            }
        }
    }

    /// What is no call any more holds up nothing, and stays until its agent has heard of it.
    #[cfg(test)]
    pub fn set_aside(&self, name: &str) -> Result<()> {
        Ok(self.own()?.map_or(Ok(()), |own| own.rename(name, &format!("{ASIDE}{name}")))?)
    }

    pub fn aside(&self) -> Vec<String> {
        self.all().unwrap_or_default().into_iter().filter(|name| name.starts_with(ASIDE)).collect()
    }

    /// What a call names as proof, or to show, until the hub has answered. This needs no lock: no other call has its id.
    pub fn add_file(&self, id: &str, hash: Hash, data: &[u8]) -> Result<()> {
        let own = Own::make(&self.root, PLACE.as_ref())?;
        own.write_through(&format!("{NAMED}{id}-{hash}"), data)?;
        self.sync(&own, true)
    }

    /// The hub has answered this call, or it is kept here and still needs them.
    pub fn drop_files(&self, id: &str) -> Result<()> {
        let Some(own) = self.own()? else { return Ok(()) };
        let all = own.names()?;
        if !all.iter().any(|name| parts(name).is_some_and(|(_, kept)| kept == id)) {
            let its = format!("{NAMED}{id}-");
            all.iter().filter(|name| name.starts_with(&its)).for_each(|name| own.remove(name));
        }
        Ok(())
    }
}

impl Queued {
    /// The queued calls, oldest first.
    pub fn names(&self) -> &[String] {
        &self.calls
    }

    /// Reads one queued call through the open directory handle.
    pub fn read(&self, name: &str) -> Result<Option<(String, Kept)>> {
        let Some(own) = &self.own else { return Ok(None) };
        read_in(own, name)
    }

    /// Reads a blob directly by hash, falling back to indexed `named-*` copies without re-listing.
    pub fn content(&self, hash: Hash) -> Result<Arc<[u8]>> {
        let Some(own) = &self.own else { return Err(file_gone(hash)) };
        let name = hash.to_string();
        let mut unreadable = None;
        if let Some(data) = read_matching(own, &name, hash, &mut unreadable) {
            return Ok(data);
        }
        if let Some(copies) = self.named_by_hash.get(&hash) {
            for copy in copies {
                if let Some(data) = read_matching(own, copy, hash, &mut unreadable) {
                    return Ok(data);
                }
            }
        }
        Err(unreadable.map_or_else(|| file_gone(hash), Into::into))
    }

    pub fn set_aside(&mut self, name: &str) -> Result<()> {
        if let Some(own) = &self.own {
            own.rename(name, &format!("{ASIDE}{name}"))?;
        }
        self.finish(name);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        if let Some(own) = &self.own {
            own.remove(name);
        }
        self.finish(name);
    }

    /// Removes any `named-*` attachments known for `id` once no queued call still needs `id`.
    pub fn drop_files(&mut self, id: &str) {
        if self.kept.contains_key(id) {
            return;
        }
        let Some(own) = &self.own else { return };
        let Some(files) = self.named.remove(id) else { return };
        for name in files {
            own.remove(&name);
            if let Some(hash) = named_hash(&name)
                && let Some(copies) = self.named_by_hash.get_mut(&hash)
            {
                copies.remove(&name);
                if copies.is_empty() {
                    self.named_by_hash.remove(&hash);
                }
            }
        }
    }

    fn finish(&mut self, name: &str) {
        if let Some((_, id)) = parts(name)
            && let Some(calls) = self.kept.get_mut(id)
        {
            calls.remove(name);
            if calls.is_empty() {
                self.kept.remove(id);
            }
        }
    }
}

/// Where a call names files, as proof or to show: `old.png@<hash> -> new.png@<hash>`.
const NAMES: [&str; 2] = ["proof", "show"];

fn files(one: &Value) -> impl Iterator<Item = Hash> {
    one.as_str().unwrap_or_default().split("->").filter_map(|side| side.trim().rsplit_once('@')?.1.parse().ok())
}

pub fn named_in(args: &Value) -> HashSet<Hash> {
    let all = |field: &str| match args.get(field) {
        Some(Value::Array(all)) => &all[..],
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    NAMES.into_iter().flat_map(all).flat_map(files).collect()
}

/// The call goes without the files that it names and that nobody else may see.
pub fn drop_named(args: &mut Value, is_secret: impl Fn(Hash) -> bool) {
    for field in NAMES {
        match args.get_mut(field) {
            Some(Value::Array(all)) => all.retain(|one| !files(one).any(&is_secret)),
            Some(one) if files(one).any(&is_secret) => *one = Value::Array(vec![]),
            _ => {}
        }
    }
}

/// The number and the id in the name of a call.
fn parts(name: &str) -> Option<(u64, &str)> {
    let (number, id) = name.split_once('-')?;
    (number.len() == 20 && is_id(id)).then_some((number.parse().ok()?, id))
}

/// The content hash at the end of a `named-*` file, if any.
fn named_hash(name: &str) -> Option<Hash> {
    let rest = name.strip_prefix(NAMED)?;
    let start = rest.len().checked_sub(64)?;
    rest.get(start..)?.parse().ok()
}

fn file_gone(hash: Hash) -> knujia_core::Error {
    err!("file_gone", "What was to be shown as {hash} isn't here.")
        .status(409)
        .next("Name the file by its path alone, without @ and what follows it.")
}

/// Nothing if there is no such file, whatever else has its name.
fn data_in(own: &Own, name: &str) -> io::Result<Option<Vec<u8>>> {
    let read = |file: std::fs::File| {
        let mut data = Vec::with_capacity(4096);
        file.take(MAX_FILE).read_to_end(&mut data)?;
        Ok(data)
    };
    match own.file(name, OFlags::RDONLY).and_then(read) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.raw_os_error().is_none_or(|code| [Errno::NOENT, Errno::LOOP].iter().any(|e| e.raw_os_error() == code)) => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_in(own: &Own, name: &str) -> Result<Option<(String, Kept)>> {
    let Some((_, id)) = parts(name) else { return Ok(None) };
    Ok(data_in(own, name)?.and_then(|data| serde_json::from_slice(&data).ok()).map(|kept| (id.into(), kept)))
}

fn read_matching(own: &Own, name: &str, hash: Hash, unreadable: &mut Option<io::Error>) -> Option<Arc<[u8]>> {
    match data_in(own, name) {
        Ok(Some(data)) if Hash::of(&data) == hash => Some(data.into()),
        Ok(_) => None,
        Err(e) => {
            unreadable.get_or_insert(e);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs;

    fn kept() -> Kept {
        Kept { command: "say".into(), request: Request::default() }
    }

    fn id(n: usize) -> String {
        format!("{n:024x}")
    }

    #[test]
    fn what_the_call_before_had_is_neither_read_nor_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        let read = Cell::new(0);
        let data = |n: usize| Arc::<[u8]>::from(n.to_string().into_bytes());
        for n in 1..=3 {
            let contents: HashSet<Hash> = (0..n * 10).map(|n| Hash::of(&data(n))).collect();
            let find = |hash| Ok((0..n * 10).map(data).find(|data| Hash::of(data) == hash).inspect(|_| read.set(read.get() + 1)).unwrap());
            later.add(&id(n), &kept(), &contents, find).unwrap();
        }
        assert_eq!(read.get(), 30);
        let names = later.names().unwrap();
        assert_eq!(names.iter().map(|name| parts(name).unwrap().1.to_string()).collect::<Vec<_>>(), [id(1), id(2), id(3)]);
        // The contents are there until the last one is gone.
        later.remove(&names[0]);
        later.clear();
        assert_eq!(&*later.content(Hash::of(&data(7))).unwrap(), b"7");
        names.iter().for_each(|name| later.remove(name));
        later.clear();
        assert!(later.all().unwrap().is_empty());
    }

    #[test]
    fn a_call_that_is_over_takes_no_file_from_another_one() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        let picture = Hash::of(b"picture");
        (1..=3).for_each(|n| later.add_file(&id(n), picture, b"picture").unwrap());
        later.add(&id(3), &kept(), &HashSet::new(), |_| unreachable!("there is nothing to read")).unwrap();
        for n in 1..=3 {
            later.drop_files(&id(n)).unwrap();
            assert_eq!(&*later.content(picture).unwrap(), b"picture");
        }
        later.remove(&later.names().unwrap()[0]);
        later.drop_files(&id(3)).unwrap();
        // One whose program has ended in the middle, and one that is still on its way.
        for n in [4, 5] {
            later.add_file(&id(n), Hash::of(&[n as u8]), &[n as u8]).unwrap();
        }
        let old = fs::File::options().write(true).open(dir.path().join(PLACE).join(format!("{NAMED}{}-{}", id(4), Hash::of(&[4])))).unwrap();
        old.set_modified(std::time::SystemTime::now() - DAY * 2).unwrap();
        later.clear();
        assert!(later.content(Hash::of(&[4])).is_err() && later.content(Hash::of(&[5])).is_ok());
        later.drop_files(&id(5)).unwrap();
        assert!(later.content(picture).unwrap_err().is("file_gone") && later.all().unwrap().is_empty());
    }

    #[test]
    fn nobody_keeps_calls_without_end() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        let add = |n| later.add(&id(n), &kept(), &HashSet::new(), |_| unreachable!("there is nothing to read"));
        add(0).unwrap();
        for n in 2..=MOST_CALLS {
            fs::write(dir.path().join(PLACE).join(format!("{n:020}-{}", id(n))), "{}").unwrap();
        }
        assert!(add(1).unwrap_err().is("too_many"));
        later.remove(&later.names().unwrap()[0]);
        add(1).unwrap();
        assert!(later.names().unwrap().last().unwrap().ends_with(&id(1)));
    }

    #[test]
    fn what_can_not_be_read_right_now_is_an_error_and_what_is_no_call_is_nothing() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        later.add(&id(1), &kept(), &HashSet::new(), |_| unreachable!("there is nothing to read")).unwrap();
        let name = later.names().unwrap().remove(0);
        let file = dir.path().join(PLACE).join(&name);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(later.read(&name).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(later.read(&name).unwrap().unwrap().0, id(1));
        fs::write(&file, "half of i").unwrap();
        assert!(later.read(&name).unwrap().is_none());
        fs::remove_file(&file).unwrap();
        symlink("/etc/hosts", &file).unwrap();
        assert!(later.read(&name).unwrap().is_none());
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(later.read(&name).unwrap().is_none());
        later.set_aside(&name).unwrap();
        assert!(later.is_empty() && later.aside().len() == 1);
    }

    #[test]
    fn content_returns_direct_blob_and_falls_back_to_named_on_missing_corrupt_symlink_or_dir() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        let empty = Hash::of(b"");
        assert!(later.content(empty).unwrap_err().is("file_gone"));

        // Direct `<hash>` hit returns exact bytes (including empty content).
        let direct_bytes = b"direct-blob-payload";
        let direct_hash = Hash::of(direct_bytes);
        let hashes: HashSet<Hash> = [direct_hash, empty].into_iter().collect();
        later.add(&id(1), &kept(), &hashes, |h| Ok(if h == direct_hash { direct_bytes.as_slice().into() } else { b"".as_slice().into() })).unwrap();
        assert_eq!(&*later.content(direct_hash).unwrap(), direct_bytes);
        assert_eq!(&*later.content(empty).unwrap(), b"");

        let place = dir.path().join(PLACE);

        // Missing `<hash>` falls back to `named-*-<hash>`.
        let missing_bytes = b"only-in-named";
        let missing_hash = Hash::of(missing_bytes);
        later.add_file(&id(2), missing_hash, missing_bytes).unwrap();
        assert_eq!(&*later.content(missing_hash).unwrap(), missing_bytes);

        // Corrupted `<hash>` (hash mismatch) falls back to `named-*-<hash>`.
        let corrupt_bytes = b"good-copy-in-named";
        let corrupt_hash = Hash::of(corrupt_bytes);
        fs::write(place.join(corrupt_hash.to_string()), b"corrupted-bytes").unwrap();
        assert!(later.content(corrupt_hash).unwrap_err().is("file_gone"));
        later.add_file(&id(3), corrupt_hash, corrupt_bytes).unwrap();
        assert_eq!(&*later.content(corrupt_hash).unwrap(), corrupt_bytes);

        // Symlinked `<hash>` never follows links and falls back to `named-*-<hash>`.
        let link_bytes = b"symlink-target-payload";
        let link_hash = Hash::of(link_bytes);
        let target = dir.path().join("outside");
        fs::write(&target, link_bytes).unwrap();
        symlink(&target, place.join(link_hash.to_string())).unwrap();
        assert!(later.content(link_hash).unwrap_err().is("file_gone"));
        later.add_file(&id(4), link_hash, link_bytes).unwrap();
        assert_eq!(&*later.content(link_hash).unwrap(), link_bytes);

        // Directory `<hash>` falls back to `named-*-<hash>`.
        let dir_bytes = b"dir-fallback-payload";
        let dir_hash = Hash::of(dir_bytes);
        fs::create_dir(place.join(dir_hash.to_string())).unwrap();
        assert!(later.content(dir_hash).unwrap_err().is("file_gone"));
        later.add_file(&id(5), dir_hash, dir_bytes).unwrap();
        assert_eq!(&*later.content(dir_hash).unwrap(), dir_bytes);

        // Unreadable `<hash>` without any fallback surfaces an I/O error rather than `file_gone`,
        // while still falling back to a valid `named-*-<hash>` copy when one exists.
        let locked_bytes = b"unreadable-direct-blob";
        let locked_hash = Hash::of(locked_bytes);
        let locked_path = place.join(locked_hash.to_string());
        fs::write(&locked_path, locked_bytes).unwrap();
        fs::set_permissions(&locked_path, fs::Permissions::from_mode(0o000)).unwrap();
        let err = later.content(locked_hash).unwrap_err();
        assert!(!err.is("file_gone"), "expected I/O error, got {err:?}");
        later.add_file(&id(6), locked_hash, locked_bytes).unwrap();
        let fallback = later.content(locked_hash);
        fs::set_permissions(&locked_path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(&*fallback.unwrap(), locked_bytes);
    }

    #[test]
    fn drop_files_keeps_other_calls_and_queued_calls_intact() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        // Dropping before `later/` exists is a no-op.
        later.drop_files(&id(1)).unwrap();

        let a = Hash::of(b"att-a");
        let b = Hash::of(b"att-b");
        let c = Hash::of(b"att-c");
        let plain = Hash::of(b"plain-blob");

        later.add_file(&id(1), a, b"att-a").unwrap();
        later.add_file(&id(1), b, b"att-b").unwrap();
        later.add_file(&id(2), b, b"att-b").unwrap();
        later.add_file(&id(2), c, b"att-c").unwrap();
        later.add_file(&id(3), a, b"att-a").unwrap();
        later.add(&id(2), &kept(), &HashSet::from([plain]), |_| Ok(b"plain-blob".as_slice().into())).unwrap();

        // Call 4 has no attachments; dropping it leaves everything untouched.
        later.drop_files(&id(4)).unwrap();
        assert_eq!(later.all().unwrap().len(), 7);

        // Call 1 is not queued: only its two `named-*` files are removed.
        later.drop_files(&id(1)).unwrap();
        let place = dir.path().join(PLACE);
        assert!(!place.join(format!("{NAMED}{}-{a}", id(1))).exists());
        assert!(!place.join(format!("{NAMED}{}-{b}", id(1))).exists());
        assert!(place.join(format!("{NAMED}{}-{b}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{c}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{a}", id(3))).exists());
        assert!(place.join(plain.to_string()).exists());

        // Call 2 is still queued: its `named-*` files stay until the call is removed.
        later.drop_files(&id(2)).unwrap();
        assert!(place.join(format!("{NAMED}{}-{b}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{c}", id(2))).exists());

        let call2 = later.names().unwrap().remove(0);
        later.remove(&call2);
        later.drop_files(&id(2)).unwrap();
        assert!(!place.join(format!("{NAMED}{}-{b}", id(2))).exists());
        assert!(!place.join(format!("{NAMED}{}-{c}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{a}", id(3))).exists());
        assert!(place.join(plain.to_string()).exists());
    }

    #[test]
    fn clear_keeps_aside_and_fresh_named_and_does_nothing_while_calls_wait() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        // Clearing before `later/` exists does nothing and does not create it.
        later.clear();
        assert!(!dir.path().join(PLACE).exists());

        let plain = Hash::of(b"plain-content");
        let fresh = Hash::of(b"fresh-named");
        let future = Hash::of(b"future-named");
        let expired = Hash::of(b"expired-named");

        later.add(&id(1), &kept(), &HashSet::from([plain]), |_| Ok(b"plain-content".as_slice().into())).unwrap();
        later.add(&id(9), &kept(), &HashSet::new(), |_| unreachable!()).unwrap();
        let names = later.names().unwrap();
        later.set_aside(&names[1]).unwrap();
        let aside_name = format!("{ASIDE}{}", names[1]);

        later.add_file(&id(2), fresh, b"fresh-named").unwrap();
        later.add_file(&id(3), future, b"future-named").unwrap();
        later.add_file(&id(4), expired, b"expired-named").unwrap();

        let place = dir.path().join(PLACE);
        let future_name = format!("{NAMED}{}-{future}", id(3));
        let expired_name = format!("{NAMED}{}-{expired}", id(4));
        fs::File::options().write(true).open(place.join(&future_name)).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)).unwrap();
        fs::File::options().write(true).open(place.join(&expired_name)).unwrap().set_modified(std::time::SystemTime::now() - DAY * 2).unwrap();

        // While a queued call remains, `clear` removes nothing at all.
        later.clear();
        assert!(place.join(&names[0]).exists());
        assert!(place.join(&aside_name).exists());
        assert!(place.join(plain.to_string()).exists());
        assert!(place.join(format!("{NAMED}{}-{fresh}", id(2))).exists());
        assert!(place.join(&future_name).exists());
        assert!(place.join(&expired_name).exists());

        // Once the last queued call is gone, `clear` drops plain blobs and expired `named-*`,
        // while preserving `unread-*` (`ASIDE`) and fresh/future `named-*`.
        later.remove(&names[0]);
        later.clear();
        assert!(!place.join(plain.to_string()).exists());
        assert!(!place.join(&expired_name).exists());
        assert!(place.join(&aside_name).exists());
        assert!(place.join(format!("{NAMED}{}-{fresh}", id(2))).exists());
        assert!(place.join(&future_name).exists());
    }

    #[test]
    fn queued_replay_reads_content_drops_only_finished_calls_and_preserves_concurrent_files() {
        let dir = tempfile::tempdir().unwrap();
        let later = Later::new(dir.path());
        assert!(later.queued().unwrap().names().is_empty());

        let shared = Hash::of(b"shared-proof");
        let unique = Hash::of(b"unique-proof");
        let plain = Hash::of(b"plain-blob");
        let concurrent = Hash::of(b"concurrent-proof");

        later.add_file(&id(1), shared, b"shared-proof").unwrap();
        later.add_file(&id(2), shared, b"shared-proof").unwrap();
        later.add_file(&id(2), unique, b"unique-proof").unwrap();
        later.add_file(&id(99), shared, b"shared-proof").unwrap();

        later.add(&id(1), &kept(), &HashSet::from([plain]), |_| Ok(b"plain-blob".as_slice().into())).unwrap();
        // Two queued calls sharing `id(2)` keep `id(2)`'s attachments alive until both finish.
        later.add(&id(2), &kept(), &HashSet::new(), |_| unreachable!()).unwrap();
        later.add(&id(2), &kept(), &HashSet::new(), |_| unreachable!()).unwrap();
        // Call 3 has no attachments and call 4 is corrupt JSON.
        later.add(&id(3), &kept(), &HashSet::new(), |_| unreachable!()).unwrap();
        later.add(&id(4), &kept(), &HashSet::new(), |_| unreachable!()).unwrap();

        let place = dir.path().join(PLACE);
        let corrupt_call = later.names().unwrap()[4].clone();
        fs::write(place.join(&corrupt_call), "not-json").unwrap();
        // Hostile `named-*` entries (empty, short, multi-byte UTF-8) must not panic or match valid calls.
        for hostile in ["named-", "named--x", "named-short-123", &format!("named-{}", "é".repeat(40))] {
            fs::write(place.join(hostile), b"junk").unwrap();
        }
        // Corrupted direct `<shared>` file must still fall back to indexed `named-*-<shared>`.
        fs::write(place.join(shared.to_string()), b"corrupt").unwrap();

        let mut queued = later.queued().unwrap();
        let names = queued.names().to_vec();
        assert_eq!(names.len(), 5);
        assert_eq!(&*queued.content(plain).unwrap(), b"plain-blob");
        assert_eq!(&*queued.content(shared).unwrap(), b"shared-proof");
        assert_eq!(&*queued.content(unique).unwrap(), b"unique-proof");

        // A concurrent `add_file` for a new call arrives mid-replay and must survive replay + clear.
        later.add_file(&id(100), concurrent, b"concurrent-proof").unwrap();

        // Replay call 1: removes call 1 and ONLY `named-{id(1)}-*`.
        assert_eq!(queued.read(&names[0]).unwrap().unwrap().0, id(1));
        queued.remove(&names[0]);
        queued.drop_files(&id(1));
        assert!(!place.join(format!("{NAMED}{}-{shared}", id(1))).exists());
        assert!(place.join(format!("{NAMED}{}-{shared}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{shared}", id(99))).exists());
        // Shared content is still readable via `id(2)` / `id(99)` after `id(1)`'s copy was dropped.
        assert_eq!(&*queued.content(shared).unwrap(), b"shared-proof");

        // Replay first call with `id(2)`: second call with `id(2)` still waits, so attachments stay.
        queued.remove(&names[1]);
        queued.drop_files(&id(2));
        assert!(place.join(format!("{NAMED}{}-{shared}", id(2))).exists());
        assert!(place.join(format!("{NAMED}{}-{unique}", id(2))).exists());

        // Replay second call with `id(2)`: now `id(2)`'s attachments are removed.
        queued.remove(&names[2]);
        queued.drop_files(&id(2));
        assert!(!place.join(format!("{NAMED}{}-{shared}", id(2))).exists());
        assert!(!place.join(format!("{NAMED}{}-{unique}", id(2))).exists());
        assert!(queued.content(unique).unwrap_err().is("file_gone"));

        // Replay call 3 (no attachments) and set aside corrupt call 4.
        queued.remove(&names[3]);
        queued.drop_files(&id(3));
        assert!(queued.read(&names[4]).unwrap().is_none());
        queued.set_aside(&names[4]).unwrap();

        later.clear();
        assert!(!place.join(plain.to_string()).exists());
        assert!(place.join(format!("{ASIDE}{}", names[4])).exists());
        assert!(place.join(format!("{NAMED}{}-{shared}", id(99))).exists());
        assert!(place.join(format!("{NAMED}{}-{concurrent}", id(100))).exists());
    }

    #[test]
    #[ignore]
    fn bench_later_offline_replay() {
        use std::time::Instant;
        const BLOBS: usize = 2_000;
        const CALLS: usize = 50;
        const CALLS_WITH_NAMED: usize = 10;
        const RUNS: usize = 5;

        let blob_data: Vec<(Hash, Vec<u8>)> = (0..BLOBS)
            .map(|i| {
                let data = format!("blob-{i:04}-{}", "x".repeat(240)).into_bytes();
                (Hash::of(&data), data)
            })
            .collect();
        let expected_bytes: usize = blob_data.iter().map(|(_, d)| d.len()).sum();
        let kept_bytes = serde_json::to_vec(&kept()).unwrap();

        let mut content_times = Vec::with_capacity(RUNS);
        let mut queued_content_times = Vec::with_capacity(RUNS);
        let mut drop_times = Vec::with_capacity(RUNS);
        let mut clear_times = Vec::with_capacity(RUNS);

        for run in 0..RUNS {
            let dir = tempfile::tempdir().unwrap();
            let place = dir.path().join(PLACE);
            fs::create_dir_all(&place).unwrap();
            for (hash, data) in &blob_data {
                fs::write(place.join(hash.to_string()), data).unwrap();
            }
            let mut expected_named = 0usize;
            for n in 1..=CALLS {
                let call_id = id(n);
                fs::write(place.join(format!("{n:020}-{call_id}")), &kept_bytes).unwrap();
                if n <= CALLS_WITH_NAMED {
                    for k in 0..2 {
                        let att = format!("named-{n}-{k}-{}", "a".repeat(128)).into_bytes();
                        let h = Hash::of(&att);
                        fs::write(place.join(format!("{NAMED}{call_id}-{h}")), &att).unwrap();
                        expected_named += 1;
                    }
                }
            }
            assert_eq!(expected_named, CALLS_WITH_NAMED * 2);

            let later = Later::new(dir.path());

            let t_content = Instant::now();
            let mut total_bytes = 0usize;
            for (hash, _) in &blob_data {
                total_bytes += later.content(*hash).unwrap().len();
            }
            let content_ms = t_content.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(total_bytes, expected_bytes);

            let queued_ro = later.queued().unwrap();
            let t_qcontent = Instant::now();
            let mut queued_bytes = 0usize;
            for (hash, _) in &blob_data {
                queued_bytes += queued_ro.content(*hash).unwrap().len();
            }
            let queued_content_ms = t_qcontent.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(queued_bytes, expected_bytes);
            drop(queued_ro);

            let t_drop = Instant::now();
            let mut queued = later.queued().unwrap();
            let names = queued.names().to_vec();
            assert_eq!(names.len(), CALLS);
            for name in &names {
                let call_id = parts(name).unwrap().1.to_string();
                queued.remove(name);
                queued.drop_files(&call_id);
            }
            let drop_ms = t_drop.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(later.all().unwrap().len(), BLOBS);

            let t_clear = Instant::now();
            later.clear();
            let clear_ms = t_clear.elapsed().as_secs_f64() * 1000.0;
            assert!(later.all().unwrap().is_empty());

            eprintln!(
                "bench_later_offline_replay run {}: content_2000_blobs={:.2} ms, queued_content_2000_blobs={:.2} ms, drop_files_50_calls={:.2} ms, clear_2000_blobs={:.2} ms",
                run + 1,
                content_ms,
                queued_content_ms,
                drop_ms,
                clear_ms
            );
            content_times.push(content_ms);
            queued_content_times.push(queued_content_ms);
            drop_times.push(drop_ms);
            clear_times.push(clear_ms);
        }

        let median = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let c = median(&mut content_times);
        let qc = median(&mut queued_content_times);
        let d = median(&mut drop_times);
        let cl = median(&mut clear_times);
        eprintln!(
            "bench_later_offline_replay median: content_2000_blobs={c:.2} ms, queued_content_2000_blobs={qc:.2} ms, drop_files_50_calls={d:.2} ms, clear_2000_blobs={cl:.2} ms, total_direct={:.2} ms, total_queued={:.2} ms",
            c + d + cl,
            qc + d + cl
        );
    }
}
