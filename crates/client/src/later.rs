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
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PLACE: &str = ".knujia/desk/later";
/// In front of what a call names as proof, or to show: its id, and the hash. No list of files has it.
const NAMED: &str = "named-";
/// In front of what was a call and can't be read any more.
const ASIDE: &str = "unread-";
/// Whoever has asked for more than this needs the hub.
const MOST_CALLS: usize = 1000;
/// No call takes this long.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Later {
    root: PathBuf,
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
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = self.all()?.into_iter().filter(|name| parts(name).is_some()).collect();
        names.sort_unstable();
        Ok(names)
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
    pub fn read(&self, name: &str) -> Result<Option<(String, Kept)>> {
        let Some((_, id)) = parts(name) else { return Ok(None) };
        Ok(self.data(name)?.and_then(|data| serde_json::from_slice(&data).ok()).map(|kept| (id.into(), kept)))
    }

    /// Another call may have named the same, and its copy is as good.
    pub fn content(&self, hash: Hash) -> Result<Arc<[u8]>> {
        let name = hash.to_string();
        for copy in std::iter::once(name.clone()).chain(self.all()?.into_iter().filter(|copy| copy.starts_with(NAMED) && copy.ends_with(&name))) {
            if let Some(data) = self.data(&copy)?.filter(|data| Hash::of(data) == hash) {
                return Ok(data.into());
            }
        }
        Err(err!("file_gone", "What was to be shown as {hash} isn't here.").status(409).next("Name the file by its path alone, without @ and what follows it."))
    }

    /// Nothing if there is no such file, whatever else has its name.
    fn data(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(own) = self.own()? else { return Ok(None) };
        let mut data = vec![];
        match own.file(name, OFlags::RDONLY).and_then(|file| file.take(MAX_FILE).read_to_end(&mut data)) {
            Ok(_) => Ok(Some(data)),
            Err(e) if e.raw_os_error().is_none_or(|code| [Errno::NOENT, Errno::LOOP].iter().any(|e| e.raw_os_error() == code)) => Ok(None),
            Err(e) => Err(e),
        }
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
        if self.is_empty() {
            let is_left = |name: &str| {
                let at = self.own().ok().flatten().and_then(|own| own.file(name, OFlags::RDONLY).ok()?.metadata().ok()?.modified().ok());
                at.is_some_and(|at| at.elapsed().is_ok_and(|since| since > DAY))
            };
            let all = self.all().unwrap_or_default();
            all.iter().filter(|name| !name.starts_with(ASIDE) && (!name.starts_with(NAMED) || is_left(name))).for_each(|name| self.remove(name));
        }
    }

    /// What is no call any more holds up nothing, and stays until its agent has heard of it.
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
        let all = self.all()?;
        if !all.iter().any(|name| parts(name).is_some_and(|(_, kept)| kept == id)) {
            let its = format!("{NAMED}{id}-");
            all.iter().filter(|name| name.starts_with(&its)).for_each(|name| self.remove(name));
        }
        Ok(())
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
}
