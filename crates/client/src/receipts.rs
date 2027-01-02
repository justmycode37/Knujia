//! Receipts of the newest changes of a project, sealed by its hub. If the hub goes back in time, because its
//! computer has failed or somebody has put a copy in its place, it gets from here what had landed since.

use crate::local;
use knujia_core::ids::ChangeId;
use knujia_core::objects::MAX_FILE;
use knujia_core::time::{Millis, now};
use knujia_core::wire::{Blobs, KNOWN, On, blob_offsets};
use knujia_core::{Error, Hash, Result};
use knujia_folder::Own;
use rustix::fd::AsFd;
use rustix::fs::{AtFlags, OFlags, Stat, fstat, statat};
use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// A hub goes back by minutes or hours. That much is enough for a long day.
const MOST: usize = 32 << 20;

/// Each stored receipt begins with a 32-byte seal from its hub before the packed wire message.
const SEAL: u64 = 32;

/// How long a directory waits for other computers to bring back what it stands on, in milliseconds. If nobody does, all that
/// the hub doesn't know counts as edits of its own.
const PATIENT: Millis = 90_000;

/// Receipts that the hub couldn't use: something that they stand on is missing. Nobody else may have them, so they stay.
#[derive(Serialize, Deserialize)]
struct Waits {
    on: Vec<On>,
    since: Millis,
    asked: Millis,
}

const WAITS: &str = "waits";

/// What was taken out of the project for good, as its hub has sealed it.
const NOTE: &str = "gone";

impl Waits {
    /// Less and less often: what has been missing for an hour may be gone for good. But once more before a directory gives up.
    fn is_due(&self, now: Millis) -> bool {
        now - self.asked > (self.asked - self.since).max(10_000) || self.is_over(now) && !self.is_over(self.asked)
    }

    /// Whoever can go on without these does so now.
    fn is_over(&self, now: Millis) -> bool {
        now - self.since >= PATIENT
    }
}

/// What the hub says about the changes that a computer knows.
#[derive(Deserialize)]
struct Lost {
    lost: Vec<On>,
    /// When something was taken out of the project for good, as far as it knows. An older hub doesn't say.
    forgotten: Option<Millis>,
}

/// What it says about one receipt.
#[derive(Deserialize)]
struct Brought {
    kept: bool,
    /// Something is missing before it can be used: these contents, or the change before it.
    needs: Option<Vec<Hash>>,
    #[serde(default)]
    forgotten: Millis,
}

/// File metadata used to detect when a cached receipt was replaced or modified on disk.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime: i64,
    ctime: i64,
    size: u64,
    inode: u64,
}

struct Indexed {
    stamp: Stamp,
    /// Deduplicated `(hash, file_offset, len)` spans in this receipt.
    blobs: Vec<(Hash, u64, usize)>,
}

/// Which receipts hold one content hash. Avoids a heap allocation for the common single-receipt
/// case while staying O(log n) when many receipts share a hash.
enum Places {
    One(On, u64, usize),
    Many(BTreeMap<On, (u64, usize)>),
}

impl Places {
    fn insert(&mut self, on: On, offset: u64, len: usize) {
        match self {
            Places::One(existing, off, size) if *existing == on => (*off, *size) = (offset, len),
            Places::One(existing, off, size) => {
                let mut map = BTreeMap::new();
                map.insert(*existing, (*off, *size));
                map.insert(on, (offset, len));
                *self = Places::Many(map);
            }
            Places::Many(map) => {
                map.insert(on, (offset, len));
            }
        }
    }

    fn remove(&mut self, on: On) -> bool {
        match self {
            Places::One(existing, ..) => *existing == on,
            Places::Many(map) => {
                map.remove(&on);
                map.is_empty()
            }
        }
    }

    fn visit(&self, mut f: impl FnMut(On, u64, usize)) {
        match self {
            Places::One(on, offset, len) => f(*on, *offset, *len),
            Places::Many(map) => {
                for (&on, &(offset, len)) in map {
                    f(on, offset, len);
                }
            }
        }
    }
}

#[derive(Default)]
struct Index {
    receipts: HashMap<On, Indexed>,
    by_hash: HashMap<Hash, Places>,
}

impl Index {
    fn clear(&mut self) {
        self.receipts.clear();
        self.by_hash.clear();
    }

    fn remove(&mut self, on: On) {
        if let Some(old) = self.receipts.remove(&on) {
            for (hash, _, _) in old.blobs {
                if let Entry::Occupied(mut slot) = self.by_hash.entry(hash)
                    && slot.get_mut().remove(on)
                {
                    slot.remove();
                }
            }
        }
    }

    fn insert(&mut self, on: On, entry: Indexed) {
        self.remove(on);
        for &(hash, offset, len) in &entry.blobs {
            match self.by_hash.entry(hash) {
                Entry::Vacant(slot) => {
                    slot.insert(Places::One(on, offset, len));
                }
                Entry::Occupied(mut slot) => {
                    slot.get_mut().insert(on, offset, len);
                }
            }
        }
        self.receipts.insert(on, entry);
    }

    fn remove_if_stamp(&mut self, on: On, stamp: Stamp) {
        if self.receipts.get(&on).is_some_and(|entry| entry.stamp == stamp) {
            self.remove(on);
        }
    }

    fn collect_hits(&self, wanted: &HashSet<Hash>) -> BTreeMap<On, (Stamp, Vec<(Hash, u64, usize)>)> {
        let mut hits: BTreeMap<On, (Stamp, Vec<(Hash, u64, usize)>)> = BTreeMap::new();
        for &hash in wanted {
            if let Some(places) = self.by_hash.get(&hash) {
                places.visit(|on, offset, len| {
                    if let Some(entry) = self.receipts.get(&on) {
                        hits.entry(on).or_insert_with(|| (entry.stamp, vec![])).1.push((hash, offset, len));
                    }
                });
            }
        }
        hits
    }
}

/// One for all directories of a project on this computer.
pub struct Receipts {
    home: PathBuf,
    /// Where they are in there.
    place: PathBuf,
    /// Header index of receipts on disk, kept in sync lazily against directory listings.
    index: Mutex<Index>,
}

impl Receipts {
    pub fn new(hub: &str, project: &str) -> Result<Receipts> {
        Ok(Receipts::at(local::home()?, hub, project))
    }

    pub fn at(home: PathBuf, hub: &str, project: &str) -> Receipts {
        Receipts { home, place: PathBuf::from("landed").join(&Hash::of(format!("{hub}\n{project}").as_bytes()).to_string()[..16]), index: Mutex::default() }
    }

    fn lock_index(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(|e| {
            self.index.clear_poison();
            let mut index = e.into_inner();
            index.clear();
            index
        })
    }

    fn own(&self) -> Option<Own> {
        Own::open(&self.home, &self.place).ok()
    }

    /// Oldest first.
    pub fn all(&self) -> Vec<On> {
        self.own().map(|own| all_in(&own)).unwrap_or_default()
    }

    /// When each was written.
    fn written(&self) -> Vec<(i64, On)> {
        self.own().map(|own| written_in(&own).into_iter().map(|(at, on, _)| (at, on)).collect()).unwrap_or_default()
    }

    pub fn read(&self, on: On) -> Option<Vec<u8>> {
        self.own()?.read(&name(on)).ok()
    }

    /// As many of these contents as are in here.
    pub fn contents(&self, mut wanted: HashSet<Hash>) -> Blobs {
        let mut found = Blobs::new();
        if wanted.is_empty() {
            return found;
        }
        let Some(own) = self.own() else {
            self.lock_index().clear();
            return found;
        };
        let mut on_disk = written_in(&own);
        if on_disk.is_empty() {
            self.lock_index().clear();
            return found;
        }
        let settled = disk_settled();

        // Sync the cached index against the directory listing without doing file I/O under the lock.
        let (mut unindexed, check_recent, hits) = {
            let mut index = self.lock_index();
            let mut same = 0usize;
            let mut unindexed = vec![];
            let mut check_recent = vec![];
            for (mtime, on, file_name) in &mut on_disk {
                match index.receipts.get(on) {
                    Some(entry) if entry.stamp.mtime == *mtime => {
                        same += 1;
                        if *mtime >= settled {
                            check_recent.push((*on, entry.stamp, std::mem::take(file_name)));
                        }
                    }
                    _ => unindexed.push((*on, std::mem::take(file_name))),
                }
            }
            if same < index.receipts.len() {
                let live: HashMap<On, i64> = on_disk.iter().map(|&(mtime, on, _)| (on, mtime)).collect();
                let stale: Vec<On> = index.receipts.iter().filter(|&(on, entry)| live.get(on) != Some(&entry.stamp.mtime)).map(|(&on, _)| on).collect();
                stale.into_iter().for_each(|on| index.remove(on));
            }
            let hits = if check_recent.is_empty() { Some(index.collect_hits(&wanted)) } else { None };
            (unindexed, check_recent, hits)
        };

        // For receipts written within the filesystem clock tick window, verify full stat so rapid
        // external replacements are caught immediately even on coarse-clock filesystems.
        let hits = match hits {
            Some(hits) => hits,
            None => {
                let mut vanished = vec![];
                let mut changed = vec![];
                for (on, old, file_name) in check_recent {
                    match stat_in(&own, &file_name) {
                        Some(now) if now == old => {}
                        Some(_) => changed.push((on, old, file_name)),
                        None => vanished.push((on, old)),
                    }
                }
                let mut index = self.lock_index();
                for (on, old) in vanished {
                    index.remove_if_stamp(on, old);
                }
                for (on, old, file_name) in changed {
                    index.remove_if_stamp(on, old);
                    unindexed.push((on, file_name));
                }
                index.collect_hits(&wanted)
            }
        };

        // Open each matching cached receipt at most once, newest first, verifying SHA-256 on every hit.
        let mut stale_hits = vec![];
        for (on, (stamp, mut spans)) in hits.into_iter().rev() {
            if wanted.is_empty() {
                break;
            }
            spans.retain(|(hash, ..)| wanted.contains(hash));
            if spans.is_empty() {
                continue;
            }
            spans.sort_unstable_by_key(|&(_, offset, _)| offset);
            let file_name = name(on);
            let Ok(file) = own.file(&file_name, OFlags::RDONLY) else {
                stale_hits.push((on, stamp));
                continue;
            };
            let Ok(stat) = fstat(&file) else {
                stale_hits.push((on, stamp));
                continue;
            };
            let now = stamp_of(&stat);
            if now != stamp {
                stale_hits.push((on, stamp));
                unindexed.push((on, file_name));
                continue;
            }
            if !(SEAL..=MAX_FILE).contains(&now.size) {
                stale_hits.push((on, stamp));
                continue;
            }
            let mut failed = false;
            for (hash, offset, len) in spans {
                match read_blob(&file, now.size, hash, offset, len) {
                    Some(data) => {
                        wanted.remove(&hash);
                        found.insert(hash, data.into());
                    }
                    None => failed = true,
                }
            }
            if failed {
                stale_hits.push((on, stamp));
            }
        }
        if !stale_hits.is_empty() {
            let mut index = self.lock_index();
            for (on, stamp) in stale_hits {
                index.remove_if_stamp(on, stamp);
            }
        }

        // Index only receipts not yet in memory, newest first, reading hits from the already-open file.
        if !wanted.is_empty() && !unindexed.is_empty() {
            unindexed.sort_unstable_by_key(|&(on, _)| on);
            unindexed.dedup_by_key(|(on, _)| *on);
            let mut newly_indexed = Vec::with_capacity(unindexed.len());
            let mut total_blobs = 0usize;
            for (on, file_name) in unindexed.into_iter().rev() {
                if wanted.is_empty() {
                    break;
                }
                let Ok(mut file) = own.file(&file_name, OFlags::RDONLY) else { continue };
                let Ok(stat) = fstat(&file) else { continue };
                let stamp = stamp_of(&stat);
                let blobs = read_header(&mut file, stamp.size);
                let mut failed = false;
                for &(hash, offset, len) in &blobs {
                    if wanted.contains(&hash) {
                        match read_blob(&file, stamp.size, hash, offset, len) {
                            Some(data) => {
                                wanted.remove(&hash);
                                found.insert(hash, data.into());
                            }
                            None => failed = true,
                        }
                    }
                }
                if !failed {
                    total_blobs += blobs.len();
                    newly_indexed.push((on, Indexed { stamp, blobs }));
                }
            }
            if !newly_indexed.is_empty() {
                let mut index = self.lock_index();
                index.receipts.reserve(newly_indexed.len());
                index.by_hash.reserve(total_blobs);
                for (on, entry) in newly_indexed {
                    match index.receipts.get(&on).map(|cur| cur.stamp) {
                        Some(cur) if cur == entry.stamp || cur.mtime > entry.stamp.mtime => {}
                        Some(cur) if cur.mtime == entry.stamp.mtime => index.remove(on),
                        _ => index.insert(on, entry),
                    }
                }
            }
        }

        found
    }

    pub fn remove(&self, on: On) {
        if let Some(own) = self.own() {
            own.remove(&name(on));
        }
        self.lock_index().remove(on);
    }

    /// The hub gets the changes that it has forgotten. `post` asks it something, and `look_for` sends it contents that no
    /// receipt had room for, if all of them are in the directories here. Says whether anything is different now.
    pub fn bring_back(&self, post: &dyn Fn(&str, &[u8]) -> Result<Vec<u8>>, look_for: &dyn Fn(HashSet<Hash>) -> Result<bool>) -> Result<bool> {
        let (all, known) = (self.all(), self.forgotten());
        if all.is_empty() && known == 0 {
            return Ok(false);
        }
        let Lost { lost, forgotten } = match post("lost", &serde_json::to_vec(&json!({ "changes": all }))?) {
            // It is an older one, which doesn't know this.
            Err(e) if e.status == 404 => return Ok(false),
            answer => serde_json::from_slice(&answer?)?,
        };
        let bring = |receipt: &[u8]| Ok::<Brought, Error>(serde_json::from_slice(&post("back", receipt)?)?);
        // What was taken out for good comes first, or the hub would have it again.
        let its = forgotten.filter(|at| *at < known);
        if let Some(at) = its {
            let note = self.own().and_then(|own| own.read(NOTE).ok());
            self.know(note.map(|note| bring(&note)).transpose()?.map_or(at, |brought| brought.forgotten))?;
        }
        let waiting = self.waiting().filter(|waits| !waits.is_due(now())).map(|waits| waits.on).unwrap_or_default();
        let (mut waiting, lost): (Vec<On>, Vec<On>) = lost.into_iter().partition(|on| waiting.contains(on));
        for on in &lost {
            // One that can't be read is nothing, or the hub would ask for it forever.
            let Some(receipt) = self.read(*on) else {
                self.remove(*on);
                continue;
            };
            let mut brought = bring(&receipt)?;
            if let Some(missing) = brought.needs.take_if(|missing| !missing.is_empty()) {
                brought = if look_for(missing.into_iter().collect())? { bring(&receipt)? } else { Brought { needs: Some(vec![]), ..brought } };
            }
            // Those after it may be of use all the same: the hub may have gone back before, and on since.
            if brought.needs.is_some() {
                waiting.push(*on);
            } else if !brought.kept {
                self.remove(*on);
            }
        }
        if !lost.is_empty() {
            self.wait_with(waiting)?;
        }
        Ok(its.is_some() || !lost.is_empty())
    }

    /// The hub can't use these yet. Since when that is so.
    fn wait_with(&self, mut on: Vec<On>) -> Result<()> {
        on.sort_unstable();
        let since = self.waiting().filter(|waits| on.iter().all(|on| waits.on.contains(on))).map_or_else(now, |waits| waits.since);
        self.write(&Waits { on, since, asked: now() })
    }

    fn write(&self, waits: &Waits) -> Result<()> {
        let own = Own::make(&self.home, &self.place)?;
        if waits.on.is_empty() {
            own.remove(WAITS);
            return Ok(());
        }
        Ok(own.write(WAITS, &serde_json::to_vec(waits)?)?)
    }

    /// Another computer may still bring what is missing.
    pub fn is_patient(&self) -> bool {
        self.waiting().is_some_and(|waits| !waits.is_over(now()))
    }

    fn waiting(&self) -> Option<Waits> {
        let mut waits: Waits = serde_json::from_slice(&self.own()?.read(WAITS).ok()?).ok()?;
        let all = self.all();
        waits.on.retain(|on| all.contains(on));
        (!waits.on.is_empty()).then_some(waits)
    }

    /// The hub knows this one. If it has waited, it is done, and each of the others is asked about on its own.
    pub fn is_back(&self, on: On) {
        if let Some(mut waits) = self.waiting().filter(|waits| waits.on.contains(&on)) {
            waits.on.retain(|other| *other != on);
            // If that fails, it is asked about once more.
            _ = self.write(&waits);
        }
    }

    /// First the newest change, which the hub should know. Now and then it is one that waits, because another computer may
    /// have brought what was missing. Then those that came last: after a hub has gone back, the highest numbers may be of
    /// changes that have lost their place, and say nothing about what is here of the new ones.
    pub fn known(&self) -> Vec<On> {
        let (mut all, waits) = (self.written(), self.waiting());
        let due = waits.as_ref().filter(|waits| waits.is_due(now())).and_then(|waits| waits.on.last().copied());
        all.retain(|(_, on)| waits.as_ref().is_none_or(|waits| !waits.on.contains(on)));
        all.sort_unstable();
        let first = due.or_else(|| all.iter().map(|(_, on)| *on).max());
        first.into_iter().chain(all.into_iter().rev().map(|(_, on)| on).filter(|on| Some(*on) != first)).take(KNOWN + 1).collect()
    }

    /// When something was taken out of the project for good, as far as these know.
    pub fn forgotten(&self) -> Millis {
        self.own().and_then(|own| String::from_utf8(own.read("forgotten").ok()?).ok()?.parse().ok()).unwrap_or(0)
    }

    pub fn know(&self, forgotten: Millis) -> Result<()> {
        local::private_dir(&self.home)?;
        Ok(Own::make(&self.home, &self.place)?.write("forgotten", forgotten.to_string().as_bytes())?)
    }

    /// Something was taken out of the project for good at that time, so nothing from before stays. Says whether an
    /// answer that knows of nothing newer is new enough to keep what it brings. Only what has the `note` counts as known, so
    /// that the hub gets it back if it forgets that.
    pub fn forget(&self, at: Millis, note: Option<&[u8]>) -> Result<bool> {
        let known = self.forgotten();
        if at > known {
            self.all().into_iter().for_each(|on| self.remove(on));
            self.lock_index().clear();
            if let Some(note) = note {
                local::private_dir(&self.home)?;
                Own::make(&self.home, &self.place)?.write(NOTE, note)?;
                self.know(at)?;
            }
        }
        Ok(at >= known)
    }

    /// Only room counts, not the numbers: an answer can be late, and what had this number before the hub went
    /// back may be nowhere else.
    pub fn keep(&self, on: On, receipt: &[u8]) -> Result<()> {
        local::private_dir(&self.home)?;
        let own = Own::make(&self.home, &self.place)?;
        let mut room = MOST.saturating_sub(receipt.len());
        let mut removed = vec![];
        for old in all_in(&own).into_iter().rev() {
            let old_name = name(old);
            let size = stat_in(&own, &old_name).map_or(0, |stat| usize::try_from(stat.size).unwrap_or(usize::MAX));
            if size > room {
                own.remove(&old_name);
                removed.push(old);
                room = 0;
            } else {
                room -= size;
            }
        }
        let file_name = name(on);
        own.write(&file_name, receipt)?;
        let entry = stat_in(&own, &file_name)
            .filter(|stamp| stamp.size == receipt.len() as u64)
            .map(|stamp| Indexed { stamp, blobs: parse_header_slice(receipt) });
        let mut index = self.lock_index();
        for old in removed {
            index.remove(old);
        }
        match entry {
            Some(entry) => index.insert(on, entry),
            None => index.remove(on),
        }
        Ok(())
    }
}

fn name((id, hash): On) -> String {
    format!("{}-{hash}", id.0)
}

fn parse_hash(text: &str) -> Option<Hash> {
    let bytes: &[u8; 64] = text.as_bytes().try_into().ok()?;
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (slot, &[hi, lo]) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *slot = digit(hi)? << 4 | digit(lo)?;
    }
    Some(Hash(out))
}

fn parse_name(text: &str) -> Option<On> {
    let (id, hash) = text.split_once('-')?;
    // Reject non-canonical integer forms so each filename maps to at most one `On`.
    if id.len() > 1 && id.starts_with('0') || id.starts_with('+') {
        return None;
    }
    Some((ChangeId(id.parse().ok()?), parse_hash(hash)?))
}

fn written_in(own: &Own) -> Vec<(i64, On, String)> {
    own.written().unwrap_or_default().into_iter().filter_map(|(at, name)| Some((at, parse_name(&name)?, name))).collect()
}

fn all_in(own: &Own) -> Vec<On> {
    let mut all: Vec<On> = written_in(own).into_iter().map(|(_, on, _)| on).collect();
    all.sort_unstable();
    all
}

fn nanos(s: i64, ns: i64) -> i64 {
    s.saturating_mul(1_000_000_000).saturating_add(ns)
}

/// A file modified after this may be replaced within the same filesystem clock tick.
fn disk_settled() -> i64 {
    #[cfg(target_os = "linux")]
    let clock = ClockId::RealtimeCoarse;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Realtime;
    let now = clock_gettime(clock);
    nanos(now.tv_sec as _, now.tv_nsec as _) - 20_000_000
}

fn stamp_of(s: &Stat) -> Stamp {
    Stamp {
        mtime: nanos(s.st_mtime as _, s.st_mtime_nsec as _),
        ctime: nanos(s.st_ctime as _, s.st_ctime_nsec as _),
        size: s.st_size.max(0) as u64,
        inode: s.st_ino as _,
    }
}

fn stat_in(own: &Own, name: &str) -> Option<Stamp> {
    Some(stamp_of(&statat(own.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW).ok()?))
}

/// Parses only the wire header from an in-memory receipt slice after its 32-byte seal.
fn parse_header_slice(receipt: &[u8]) -> Vec<(Hash, u64, usize)> {
    let len = receipt.len() as u64;
    if !(SEAL..=MAX_FILE).contains(&len) {
        return vec![];
    }
    let mut body = &receipt[SEAL as usize..];
    let Ok(spans) = blob_offsets(&mut body, len - SEAL) else {
        return vec![];
    };
    dedup_last(spans.into_iter().map(|(hash, offset, len)| (hash, offset + SEAL, len)).collect())
}

/// Parses only the wire header after the 32-byte seal, returning deduplicated `(hash, file_offset, len)` spans.
fn read_header(file: &mut File, file_len: u64) -> Vec<(Hash, u64, usize)> {
    let Some(body_len) = file_len.checked_sub(SEAL).filter(|_| file_len <= MAX_FILE) else {
        return vec![];
    };
    if file.seek(SeekFrom::Start(SEAL)).is_err() {
        return vec![];
    }
    let Ok(spans) = blob_offsets(file, body_len) else {
        return vec![];
    };
    dedup_last(spans.into_iter().map(|(hash, offset, len)| (hash, offset + SEAL, len)).collect())
}

/// Keeps the last occurrence of each hash so duplicate entries match `wire::unpack` and stay bounded.
fn dedup_last(mut spans: Vec<(Hash, u64, usize)>) -> Vec<(Hash, u64, usize)> {
    if spans.len() <= 1 {
        return spans;
    }
    if spans.len() <= 32 {
        let mut write = 0;
        for read in 0..spans.len() {
            if !spans[read + 1..].iter().any(|&(other, ..)| other == spans[read].0) {
                spans[write] = spans[read];
                write += 1;
            }
        }
        spans.truncate(write);
        return spans;
    }
    let mut seen = HashSet::with_capacity(spans.len());
    let mut out = Vec::with_capacity(spans.len());
    for span in spans.into_iter().rev() {
        if seen.insert(span.0) {
            out.push(span);
        }
    }
    out.reverse();
    out
}

/// Reads one blob by offset and checks its SHA-256 hash so damaged bytes never leave here.
fn read_blob(file: &File, file_len: u64, hash: Hash, offset: u64, len: usize) -> Option<Vec<u8>> {
    if offset.checked_add(len as u64).is_none_or(|end| end > file_len) {
        return None;
    }
    let mut buf = vec![0u8; len];
    file.read_exact_at(&mut buf, offset).ok()?;
    (Hash::of(&buf) == hash).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::MAX_FILE;
    use knujia_core::wire::pack;
    use std::sync::Arc;
    use std::time::Instant;

    fn on(id: i64, tag: &str) -> On {
        (ChangeId(id), Hash::of(tag.as_bytes()))
    }

    fn blob(label: &str, size: usize) -> (Hash, Arc<[u8]>) {
        let mut data = vec![0u8; size];
        let seed = Hash::of(label.as_bytes()).0;
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = seed[i % seed.len()].wrapping_add((i >> 5) as u8);
        }
        let data: Arc<[u8]> = data.into();
        (Hash::of(&data), data)
    }

    fn sealed_receipt(id: i64, tag: &str, blobs: &[(Hash, Arc<[u8]>)]) -> Vec<u8> {
        let this = on(id, tag);
        let before = on(id - 1, "before");
        let head = json!({
            "project": Hash::of(b"project"),
            "on": this,
            "before": before,
            "rows": [
                ["changes", { "id": id, "hash": this.1.to_string(), "summary": format!("change {id}"), "at": id * 1000 }],
                ["submissions", { "id": id, "agent": "ann", "at": id * 1000 }],
            ],
            "edits": {},
            "undoes": null,
        });
        let body = pack(&head, blobs).unwrap();
        let seal = Hash::of_parts(&[b"seal", &body]);
        [&seal.0[..], &body].concat()
    }

    #[test]
    fn receipts_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Receipts>();
    }

    #[test]
    fn nobody_gives_up_without_asking_once_more() {
        let asked = |asked| Waits { on: vec![], since: 0, asked };
        assert!(!asked(0).is_due(10_000) && asked(0).is_due(10_001));
        assert!(!asked(60_000).is_due(PATIENT - 1) && asked(60_000).is_due(PATIENT) && !asked(PATIENT).is_due(PATIENT + 10_001));
        assert!(!asked(0).is_over(PATIENT - 1) && asked(0).is_over(PATIENT));
    }

    #[test]
    fn the_newest_receipts_stay_as_long_as_there_is_room() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "x");
        assert!(receipts.all().is_empty());
        for id in 1..=5 {
            receipts.keep(on(id, "a"), &vec![0; MOST / 4 + 1]).unwrap();
        }
        assert_eq!(receipts.read(on(5, "a")).unwrap().len(), MOST / 4 + 1);
        assert_eq!(receipts.all(), [on(3, "a"), on(4, "a"), on(5, "a")]);
        // This answer is late, and from a hub that has gone back.
        receipts.keep(on(4, "b"), b"4").unwrap();
        assert_eq!(receipts.all().iter().map(|on| on.0.0).collect::<Vec<_>>(), [3, 4, 4, 5]);
        assert_eq!(receipts.read(on(4, "b")).unwrap(), b"4");
        receipts.remove(on(4, "b"));
        assert_eq!(receipts.all(), [on(3, "a"), on(4, "a"), on(5, "a")]);
        // Something in them was taken out of the project for good, and one answer is from before.
        let forget = |at| receipts.forget(at, Some(b"what")).unwrap();
        assert!(receipts.forget(7, None).unwrap() && forget(0), "nobody could tell the hub what it was");
        assert!(forget(7) && !forget(0));
        assert!(receipts.all().is_empty());
        receipts.keep(on(6, "a"), b"6").unwrap();
        assert!(forget(7));
        assert_eq!(receipts.all(), [on(6, "a")]);
    }

    #[test]
    fn contents_finds_blobs_across_receipts_and_skips_json_only_and_short_files() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "p");
        assert!(receipts.contents(HashSet::new()).is_empty());
        assert!(receipts.contents([Hash::of(b"missing")].into()).is_empty());

        let (h1, d1) = blob("a1", 128);
        let (h2, d2) = blob("a2", 256);
        let (h3, d3) = blob("b1", 512);
        let (h_empty, d_empty) = (Hash::of(b""), Arc::<[u8]>::from(&b""[..]));
        receipts.keep(on(1, "r1"), &sealed_receipt(1, "r1", &[(h1, d1.clone()), (h2, d2.clone())])).unwrap();
        // Plain JSON receipt (0 blobs) starts with `{` right after the 32-byte seal.
        receipts.keep(on(2, "r2"), &sealed_receipt(2, "r2", &[])).unwrap();
        // Too short to have a wire body, and exact 32-byte seal with empty body.
        receipts.keep(on(3, "short"), &[0u8; 10]).unwrap();
        receipts.keep(on(4, "seal_only"), &[0u8; 32]).unwrap();
        receipts.keep(on(5, "r5"), &sealed_receipt(5, "r5", &[(h3, d3.clone()), (h_empty, d_empty.clone())])).unwrap();

        let miss = Hash::of(b"never");
        let wanted: HashSet<Hash> = [h1, h2, h3, h_empty, miss].into();
        let expected: Blobs = [(h1, d1), (h2, d2), (h3, d3), (h_empty, d_empty)].into();
        // Warm (reused instance after keep) and cold (fresh instance) both match.
        assert_eq!(receipts.contents(wanted.clone()), expected);
        assert_eq!(receipts.contents(wanted.clone()), expected);
        let cold = Receipts::at(home.path().into(), "hub", "p");
        assert_eq!(cold.contents(wanted.clone()), expected);
        assert_eq!(cold.contents(HashSet::new()), Blobs::new());
    }

    #[test]
    fn corrupt_truncated_damaged_and_oversized_receipts_fall_back_to_older_ones() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "p");
        let (h1, d1) = blob("good1", 300);
        let (h2, d2) = blob("good2", 400);
        let (h_only_bad, d_only_bad) = blob("only_bad", 200);

        // Oldest receipt holds valid copies of h1 and h2.
        receipts.keep(on(1, "old"), &sealed_receipt(1, "old", &[(h1, d1.clone()), (h2, d2.clone())])).unwrap();

        // Receipt 2: truncated in the middle of its blob payload.
        let mut trunc_body = sealed_receipt(2, "trunc_body", &[(h1, d1.clone())]);
        trunc_body.truncate(trunc_body.len() - 10);
        receipts.keep(on(2, "trunc_body"), &trunc_body).unwrap();

        // Receipt 3: truncated inside the JSON header.
        let mut trunc_head = sealed_receipt(3, "trunc_head", &[(h1, d1.clone())]);
        trunc_head.truncate(45);
        receipts.keep(on(3, "trunc_head"), &trunc_head).unwrap();

        // Receipt 4: invalid JSON header after length prefix.
        let mut bad_json = vec![0u8; 32];
        bad_json.extend_from_slice(&5u32.to_be_bytes());
        bad_json.extend_from_slice(b"nope!");
        receipts.keep(on(4, "bad_json"), &bad_json).unwrap();

        // Receipt 5: damaged blob bytes (bit flip in payload) for h1 and h_only_bad.
        let mut damaged = sealed_receipt(5, "damaged", &[(h1, d1.clone()), (h_only_bad, d_only_bad.clone())]);
        let end = damaged.len();
        damaged[end - 1] ^= 1;
        damaged[end - d_only_bad.len() - 1] ^= 1;
        receipts.keep(on(5, "damaged"), &damaged).unwrap();

        // Receipt 6: oversized sparse file (> MAX_FILE).
        let huge = home.path().join(&receipts.place).join(name(on(6, "huge")));
        std::fs::File::create(&huge).unwrap().set_len(MAX_FILE + 1).unwrap();

        let wanted: HashSet<Hash> = [h1, h2, h_only_bad].into();
        let expected: Blobs = [(h1, d1), (h2, d2)].into();
        assert_eq!(receipts.contents(wanted.clone()), expected);
        let cold = Receipts::at(home.path().into(), "hub", "p");
        assert_eq!(cold.contents(wanted), expected);
    }

    #[test]
    fn cache_tracks_remove_forget_and_external_mutations() {
        let home = tempfile::tempdir().unwrap();
        let a = Receipts::at(home.path().into(), "hub", "p");
        let b = Receipts::at(home.path().into(), "hub", "p");
        let (h1, d1) = blob("v1", 256);
        let (h2, d2) = blob("v2", 384);
        let (h3, d3) = blob("v3", 512);

        a.keep(on(1, "r1"), &sealed_receipt(1, "r1", &[(h1, d1.clone())])).unwrap();
        assert_eq!(a.contents([h1].into()), [(h1, d1.clone())].into());

        // External instance adds receipt 2: `a` sees it immediately.
        b.keep(on(2, "r2"), &sealed_receipt(2, "r2", &[(h2, d2.clone())])).unwrap();
        assert_eq!(a.contents([h1, h2].into()), [(h1, d1.clone()), (h2, d2.clone())].into());

        // External atomic replacement of receipt 2 (new inode, different content/size): `a` sees h3 and drops h2.
        b.keep(on(2, "r2"), &sealed_receipt(2, "r2", &[(h3, d3.clone())])).unwrap();
        assert_eq!(a.contents([h2, h3].into()), [(h3, d3.clone())].into());

        // External in-place overwrite (same inode, different content/size) of receipt 1.
        let path1 = home.path().join(&a.place).join(name(on(1, "r1")));
        std::fs::write(&path1, sealed_receipt(1, "r1", &[(h2, d2.clone())])).unwrap();
        assert_eq!(a.contents([h1, h2].into()), [(h2, d2.clone())].into());

        // External deletion of receipt 1.
        std::fs::remove_file(&path1).unwrap();
        assert!(a.contents([h2].into()).is_empty());

        // `remove` and `forget` invalidate immediately.
        a.keep(on(3, "r3"), &sealed_receipt(3, "r3", &[(h1, d1.clone())])).unwrap();
        assert_eq!(a.contents([h1].into()), [(h1, d1.clone())].into());
        a.remove(on(3, "r3"));
        assert!(a.contents([h1].into()).is_empty());

        a.keep(on(4, "r4"), &sealed_receipt(4, "r4", &[(h1, d1.clone())])).unwrap();
        assert_eq!(a.contents([h1, h3].into()), [(h1, d1), (h3, d3)].into());
        assert!(a.forget(100, Some(b"note")).unwrap());
        assert!(a.contents([h1, h3].into()).is_empty());
    }

    #[test]
    fn large_headers_duplicate_entries_and_partial_corruption_are_handled() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "p");
        let (h1, d1) = blob("alpha", 256);
        let (h2, d2) = blob("beta", 384);

        // Receipt 1: valid backup for h2.
        receipts.keep(on(1, "backup"), &sealed_receipt(1, "backup", &[(h2, d2.clone())])).unwrap();

        // Receipt 2: JSON header > 4 KiB (exercises heap fallback) + duplicate hash entry.
        let big_head = json!({ "pad": "z".repeat(6000) });
        let body = pack(&big_head, &[(h1, d1.clone()), (h1, d1.clone())]).unwrap();
        let sealed = [&[0u8; 32][..], &body].concat();
        receipts.keep(on(2, "big"), &sealed).unwrap();
        assert_eq!(receipts.contents([h1].into()), [(h1, d1.clone())].into());

        // Receipt 3: h1 intact, h2 damaged -> h1 comes from receipt 3 (verified), h2 falls back to receipt 1.
        let mut mixed = sealed_receipt(3, "mixed", &[(h1, d1.clone()), (h2, d2.clone())]);
        *mixed.last_mut().unwrap() ^= 1;
        receipts.keep(on(3, "mixed"), &mixed).unwrap();
        assert_eq!(receipts.contents([h1, h2].into()), [(h1, d1.clone()), (h2, d2)].into());

        // Receipt 4: > 32 blobs with duplicates exercises the HashSet dedup path, and non-canonical filenames are ignored.
        let mut many: Vec<(Hash, Arc<[u8]>)> = (0..40).map(|i| blob(&format!("many-{i}"), 64)).collect();
        many.push(many[0].clone());
        receipts.keep(on(4, "many"), &sealed_receipt(4, "many", &many)).unwrap();
        let weird = home.path().join(&receipts.place).join(format!("01-{}", Hash::of(b"weird")));
        std::fs::write(&weird, sealed_receipt(1, "weird", &[(h1, d1.clone())])).unwrap();
        let wanted_many: HashSet<Hash> = [many[0].0, many[39].0].into();
        assert_eq!(receipts.contents(wanted_many), [many[0].clone(), many[39].clone()].into());
    }

    #[test]
    fn directory_removal_and_in_place_blob_corruption_never_serve_stale_or_bad_bytes() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "p");
        let (h1, d1) = blob("one", 256);
        let (h2, d2) = blob("two", 256);

        receipts.keep(on(1, "old"), &sealed_receipt(1, "old", &[(h1, d1.clone())])).unwrap();
        receipts.keep(on(2, "new"), &sealed_receipt(2, "new", &[(h1, d1.clone()), (h2, d2.clone())])).unwrap();
        // Warm the index with both receipts.
        assert_eq!(receipts.contents([h1, h2].into()), [(h1, d1.clone()), (h2, d2.clone())].into());

        // Flip 1 byte of the last blob in receipt 2 in-place (same size, same inode, possibly same mtime tick!).
        let path2 = home.path().join(&receipts.place).join(name(on(2, "new")));
        let mut raw = std::fs::read(&path2).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        std::fs::write(&path2, &raw).unwrap();
        // h2 is now damaged (rejected!); h1 still comes through verified.
        assert_eq!(receipts.contents([h1, h2].into()), [(h1, d1.clone())].into());

        // Removing the entire landed directory clears cached state immediately, and recreation works.
        std::fs::remove_dir_all(home.path().join(&receipts.place)).unwrap();
        assert!(receipts.contents([h1].into()).is_empty());
        assert!(receipts.lock_index().receipts.is_empty());
        receipts.keep(on(3, "fresh"), &sealed_receipt(3, "fresh", &[(h2, d2.clone())])).unwrap();
        assert_eq!(receipts.contents([h1, h2].into()), [(h2, d2)].into());
    }

    #[test]
    fn random_mutations_match_cold_scan_and_stay_thread_safe() {
        let home = tempfile::tempdir().unwrap();
        let warm = Receipts::at(home.path().into(), "hub", "rand");
        let external = Receipts::at(home.path().into(), "hub", "rand");
        let pool: Vec<(Hash, Arc<[u8]>)> = (0..12).map(|i| blob(&format!("pool-{i}"), 64 + i * 37)).collect();
        let seed_start = 42u64;
        let mut seed = seed_start;
        let mut next = |n: usize| -> usize {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % n
        };
        let mut live_ons = vec![];
        for step in 0..80 {
            match next(6) {
                0 | 1 => {
                    let id = (next(12) + 1) as i64;
                    let tag = format!("t{}", next(3));
                    let target = on(id, &tag);
                    let count = next(4);
                    let mut chosen = Vec::with_capacity(count);
                    for _ in 0..count {
                        chosen.push(pool[next(pool.len())].clone());
                    }
                    let mut raw = sealed_receipt(id, &tag, &chosen);
                    if !chosen.is_empty() && next(5) == 0 {
                        // Occasionally corrupt or truncate the receipt.
                        if next(2) == 0 {
                            raw.truncate(raw.len() - 5);
                        } else {
                            *raw.last_mut().unwrap() ^= 1;
                        }
                    }
                    if next(2) == 0 {
                        warm.keep(target, &raw).unwrap();
                    } else {
                        external.keep(target, &raw).unwrap();
                    }
                    if !live_ons.contains(&target) {
                        live_ons.push(target);
                    }
                }
                2 if !live_ons.is_empty() => {
                    let target = live_ons.swap_remove(next(live_ons.len()));
                    if next(2) == 0 {
                        warm.remove(target);
                    } else {
                        external.remove(target);
                    }
                }
                3 if !live_ons.is_empty() => {
                    // External in-place overwrite with a distinct length so coarse-clock filesystems see it too.
                    let target = live_ons[next(live_ons.len())];
                    let chosen = [pool[next(pool.len())].clone()];
                    let path = home.path().join(&warm.place).join(name(target));
                    if path.exists() {
                        let mut raw = sealed_receipt(target.0.0, "ext", &chosen);
                        raw.extend(std::iter::repeat_n(0u8, step + 1));
                        std::fs::write(&path, raw).unwrap();
                    }
                }
                4 if step % 25 == 0 => {
                    warm.forget(step as Millis + 1, Some(b"note")).unwrap();
                    live_ons.clear();
                }
                _ => {}
            }
            let mut wanted = HashSet::new();
            for _ in 0..next(6) {
                wanted.insert(pool[next(pool.len())].0);
            }
            if next(3) == 0 {
                wanted.insert(Hash::of(b"always-missing"));
            }
            let got_warm = warm.contents(wanted.clone());
            let got_cold = Receipts::at(home.path().into(), "hub", "rand").contents(wanted.clone());
            assert_eq!(got_warm, got_cold, "seed={seed_start} step={step}");
            for (hash, data) in &got_warm {
                assert_eq!(Hash::of(data), *hash, "seed={seed_start} step={step}");
            }
        }

        // Concurrent readers + writer on the same Receipts instance.
        std::thread::scope(|scope| {
            for t in 0..4 {
                let warm = &warm;
                let pool = &pool;
                scope.spawn(move || {
                    for round in 0..20 {
                        if t == 0 {
                            let b = &pool[round % pool.len()];
                            let id = (round % 5 + 1) as i64;
                            warm.keep(on(id, "conc"), &sealed_receipt(id, "conc", std::slice::from_ref(b))).unwrap();
                        } else {
                            let wanted: HashSet<Hash> = pool.iter().step_by(t + 1).map(|(h, _)| *h).collect();
                            for (hash, data) in warm.contents(wanted) {
                                assert_eq!(Hash::of(&data), hash);
                            }
                        }
                    }
                });
            }
        });
    }

    #[test]
    #[ignore]
    fn bench_contents() {
        let home = tempfile::tempdir().unwrap();
        let receipts = Receipts::at(home.path().into(), "hub", "bench");
        // 50 receipts x 16 blobs x 32 KiB = 25.6 MiB (fits under MOST = 32 MiB).
        let mut per_receipt: Vec<Vec<Hash>> = Vec::with_capacity(50);
        for r in 1..=50i64 {
            let blobs: Vec<(Hash, Arc<[u8]>)> = (0..16).map(|b| blob(&format!("r{r}-b{b}"), 32 << 10)).collect();
            per_receipt.push(blobs.iter().map(|(h, _)| *h).collect());
            receipts.keep(on(r, &format!("r{r}")), &sealed_receipt(r, &format!("r{r}"), &blobs)).unwrap();
        }
        assert_eq!(receipts.all().len(), 50);

        let miss1: HashSet<Hash> = [Hash::of(b"not-in-any-receipt")].into();
        let oldest_hit: HashSet<Hash> = [per_receipt[0][0]].into();
        let mut spread: HashSet<Hash> = [Hash::of(b"miss-a"), Hash::of(b"miss-b")].into();
        for idx in [0, 10, 20, 35, 49] {
            spread.insert(per_receipt[idx][3]);
            spread.insert(per_receipt[idx][11]);
        }

        fn measure(label: &str, expected: usize, mut f: impl FnMut() -> Blobs) {
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                let got = std::hint::black_box(f());
                times.push(start.elapsed());
                assert_eq!(got.len(), expected);
            }
            times.sort();
            let med = times[times.len() / 2];
            eprintln!("{label:<38} median = {:>9.3} ms ({:>9} us)", med.as_secs_f64() * 1e3, med.as_micros());
        }

        eprintln!("--- Receipts::contents benchmark (50 x 512 KiB = 25.6 MiB, median of 5) ---");
        measure("1_miss (cold)", 0, || Receipts::at(home.path().into(), "hub", "bench").contents(miss1.clone()));
        measure("1_hit_oldest (cold)", 1, || Receipts::at(home.path().into(), "hub", "bench").contents(oldest_hit.clone()));
        measure("10_hits_5_receipts_2_misses (cold)", 10, || Receipts::at(home.path().into(), "hub", "bench").contents(spread.clone()));

        let warm = Receipts::at(home.path().into(), "hub", "bench");
        // Warm up the cache once before timing warm steady-state lookups.
        assert!(warm.contents(miss1.clone()).is_empty());
        measure("1_miss (warm)", 0, || warm.contents(miss1.clone()));
        measure("1_hit_oldest (warm)", 1, || warm.contents(oldest_hit.clone()));
        measure("10_hits_5_receipts_2_misses (warm)", 10, || warm.contents(spread.clone()));
    }
}
