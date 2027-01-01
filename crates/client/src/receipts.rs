//! Receipts of the newest changes of a project, sealed by its hub. If the hub goes back in time, because its
//! computer has failed or somebody has put a copy in its place, it gets from here what had landed since.

use crate::local;
use knujia_core::ids::ChangeId;
use knujia_core::time::{Millis, now};
use knujia_core::wire::{Blobs, KNOWN, On, unpack};
use knujia_core::{Error, Hash, Result};
use knujia_folder::Own;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;

/// A hub goes back by minutes or hours. That much is enough for a long day.
const MOST: usize = 32 << 20;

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

/// One for all directories of a project on this computer.
pub struct Receipts {
    home: PathBuf,
    /// Where they are in there.
    place: PathBuf,
}

impl Receipts {
    pub fn new(hub: &str, project: &str) -> Result<Receipts> {
        Ok(Receipts::at(local::home()?, hub, project))
    }

    pub fn at(home: PathBuf, hub: &str, project: &str) -> Receipts {
        Receipts { home, place: PathBuf::from("landed").join(&Hash::of(format!("{hub}\n{project}").as_bytes()).to_string()[..16]) }
    }

    fn own(&self) -> Option<Own> {
        Own::open(&self.home, &self.place).ok()
    }

    /// Oldest first.
    pub fn all(&self) -> Vec<On> {
        let mut all: Vec<On> = self.written().into_iter().map(|(_, on)| on).collect();
        all.sort_unstable();
        all
    }

    /// When each was written.
    fn written(&self) -> Vec<(i64, On)> {
        let names = self.own().and_then(|own| own.written().ok()).unwrap_or_default();
        names.iter().filter_map(|(at, name)| Some((*at, name.split_once('-')?))).filter_map(|(at, (id, hash))| Some((at, (ChangeId(id.parse().ok()?), hash.parse().ok()?)))).collect()
    }

    pub fn read(&self, on: On) -> Option<Vec<u8>> {
        self.own()?.read(&name(on)).ok()
    }

    /// As many of these contents as are in here.
    pub fn contents(&self, mut wanted: HashSet<Hash>) -> Blobs {
        let mut found = Blobs::new();
        for on in self.all().into_iter().rev() {
            if wanted.is_empty() {
                break;
            }
            // The seal is only for the hub. That a content is what its hash says is looked at here too.
            let receipt = self.read(on).and_then(|receipt| unpack::<IgnoredAny>(receipt.get(32..)?).ok());
            found.extend(receipt.into_iter().flat_map(|(_, blobs)| blobs).filter(|(hash, _)| wanted.remove(hash)));
        }
        found
    }

    pub fn remove(&self, on: On) {
        if let Some(own) = self.own() {
            own.remove(&name(on));
        }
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
        for old in self.all().into_iter().rev() {
            let size = std::fs::metadata(self.home.join(&self.place).join(name(old))).map_or(0, |file| file.len() as usize);
            if size > room {
                own.remove(&name(old));
                room = 0;
            } else {
                room -= size;
            }
        }
        Ok(own.write(&name(on), receipt)?)
    }
}

fn name((id, hash): On) -> String {
    format!("{}-{hash}", id.0)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let receipts = Receipts { home: home.path().into(), place: "landed/x".into() };
        let on = |id: i64, what: &str| (ChangeId(id), Hash::of(what.as_bytes()));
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
}
