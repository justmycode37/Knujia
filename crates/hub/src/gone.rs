//! A project that its owner has taken off the hub. Nobody finds it any more in that moment. For a week the owner can
//! bring it back as it was, and then nothing of it is left. All that says so is when it was taken off, in its row:
//! so a hub that is stopped anywhere in between goes on with it when it starts.

use crate::Caller;
use crate::hub::Hub;
use crate::people::{Need, People, Place, hashes, no_project};
use crate::care;
use knujia_core::time::{Millis, now};
use knujia_core::ids::ChangeId;
use knujia_core::{Error, Hash, Result, err, plug};
use knujia_folder::Own;
use rusqlite::OptionalExtension;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::Ordering;

/// How long it can come back.
pub const WEEK: Millis = 7 * 24 * 3_600_000;

/// What is left of it is only to be deleted.
pub(crate) fn is_over(gone: Millis) -> bool {
    gone <= now() - WEEK
}

/// For whoever is in it.
pub(crate) fn taken_off(owner: &str, name: &str) -> Error {
    err!("taken_off", "{owner} has taken {owner}/{name} off this hub, and its files are still in your folder.").status(423).next(format!("Stop here, and say so to your person: {owner} can bring it back on its page for seven days, and then you go on where you were."))
}

/// What a folder hears that is still from a deleted one.
fn another(place: &Place) -> Error {
    err!("another_project", "{} is a new project. The one that this folder belongs to was deleted, and its files are still here.", place.address()).status(410).next("If they should become a project again, the person deletes .knujia/config.json in their folder, and knujia init <name> makes one of them.")
}

impl People {
    /// Whether nobody has taken a project off since somebody came to it.
    pub(crate) fn is_there(&self, project: i64) -> Result<()> {
        let sql = "SELECT owner, name, gone FROM projects WHERE id = ?1";
        let row = self.read(|db| Ok(db.prepare_cached(sql)?.query_row((project,), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<Millis>>(2)?))).optional()?))?;
        match row {
            Some((_, _, None)) => Ok(()),
            Some((owner, name, Some(at))) if !is_over(at) => Err(taken_off(&owner, &name)),
            Some((_, name, _)) => Err(no_project(&name)),
            None => Err(no_project("")),
        }
    }

    /// An older copy would undo it, and whoever is in there has to be out.
    fn set_gone(&self, sql: &str, place: &Place) -> Result<()> {
        self.with_new_copy(|| self.write(|db| Ok(db.execute(sql, (place.id, now()))?)))?;
        self.out.send_replace(());
        Ok(())
    }

    /// Its row goes last, as it says what there is still to do.
    fn delete(&self, id: i64) -> Result<()> {
        self.with_new_copy(|| {
            self.lock_out(|db| {
                let tokens = hashes(db, "DELETE FROM tokens WHERE project = ?1 RETURNING hash", (id,))?;
                let address: String = db.query_row("SELECT owner || '/' || name FROM projects WHERE id = ?1", (id,), |row| row.get(0))?;
                db.execute("INSERT OR IGNORE INTO deleted (address) VALUES (?1)", (Hash::of(address.as_bytes()),))?;
                db.execute("DELETE FROM once WHERE project = ?1", (address,))?;
                for table in ["members", "agents", "hearts", "days", "invitations"] {
                    db.execute(&format!("DELETE FROM {table} WHERE project = ?1"), (id,))?;
                }
                db.execute("DELETE FROM projects WHERE id = ?1", (id,))?;
                Ok((tokens, ()))
            })
        })
        .map(drop)
    }

    /// Whether this address was that of a project that is deleted.
    fn was_deleted(&self, place: &Place) -> Result<bool> {
        self.read(|db| Ok(db.prepare_cached("SELECT 1 FROM deleted WHERE address = ?1")?.exists((Hash::of(place.address().as_bytes()),))?))
    }
}

/// Projects whose grace period is over and that [`Hub::delete_old`] may remove.
pub(crate) const OLD_PROJECTS_SQL: &str = "SELECT id, owner, name, file FROM projects WHERE gone IS NOT NULL AND gone <= ?1";

impl Hub {
    /// Refuses a folder that is from a deleted project of the same name, or everything in it would get into this one.
    /// `meant` is the hash of its first change, if it knows that. Without a deleted one it is the same project, and its
    /// data were lost: its folders bring them back.
    pub(crate) fn is_meant(&self, place: &Place, meant: &str) -> Result<()> {
        if meant.is_empty() || !self.people.was_deleted(place)? || self.first(place)?.to_string() == meant { Ok(()) } else { Err(another(place)) }
    }

    pub(crate) fn first(&self, place: &Place) -> Result<Hash> {
        let memory = self.memory(place);
        if let Some(first) = memory.first.get() {
            return Ok(*first);
        }
        let first = self.reach(place)?.read(|view| Ok(view.get_change(ChangeId(1))?.hash))?;
        Ok(*memory.first.get_or_init(|| first))
    }

    fn may(place: &Place, by: &Caller) -> Result<()> {
        place.allow(Need::Own)?;
        if by.person { Ok(()) } else { Err(err!("only_people", "Only {} can take {} off the hub, on its page.", place.owner, place.address()).status(403).next("Say so in the conversation with your person.")) }
    }

    /// Nobody finds it from now on.
    pub fn take_off(&self, place: &Place, by: &Caller) -> Result<()> {
        Hub::may(place, by)?;
        self.people.set_gone("UPDATE projects SET gone = ?2 WHERE id = ?1 AND gone IS NULL", place)?;
        // Whatever goes on by itself ends, and then it is closed.
        self.memory(place).set_off(true);
        Ok(())
    }

    pub fn bring_back(&self, place: &Place, by: &Caller) -> Result<()> {
        Hub::may(place, by)?;
        self.people.set_gone(&format!("UPDATE projects SET gone = NULL WHERE id = ?1 AND gone > ?2 - {WEEK}"), place)?;
        self.people.is_there(place.id)?;
        self.memory(place).set_off(false);
        Ok(())
    }

    /// As if the week was over.
    pub fn delete_now(&self, place: &Place, by: &Caller) -> Result<()> {
        Hub::may(place, by)?;
        self.people.set_gone("UPDATE projects SET gone = 0 WHERE id = ?1 AND gone <= ?2", place)?;
        self.delete_old()
    }

    /// Deletes what nobody can bring back any more. What somebody still has in their hands waits for the next time.
    pub fn delete_old(&self) -> Result<()> {
        // The hub does it by itself and a person presses the button. The second one's list would be from before, and by
        // then there may be a new project with the same name and the same files.
        let _only = self.deletes.lock();
        let old: Vec<(i64, String, String, String)> = self.people.read(|db| {
            let mut all = db.prepare_cached(OLD_PROJECTS_SQL)?;
            Ok(all.query_map((now() - WEEK,), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
        })?;
        let mut done = Ok(());
        for (id, owner, name, file) in old {
            // One that can't be deleted doesn't keep the others.
            let deleted = self.open.without(&file, || self.delete_files(&owner, &name, &file)).and_then(|is_free| if is_free { self.people.delete(id) } else { Ok(()) });
            done = done.and(deleted);
        }
        done
    }

    fn delete_files(&self, owner: &str, name: &str, file: &str) -> Result<()> {
        let dir = self.dir.parent().unwrap_or(&self.dir);
        let with = |ends: &[&str]| ends.iter().map(|end| format!("{file}.{end}")).collect::<Vec<_>>();
        remove(dir, "projects", &with(&["db", "db-wal", "db-shm", "index", "index-wal", "index-shm", "part", "new"]))?;
        // What was cloned of it.
        remove(dir, "projects/open", &[file.into()])?;
        remove(dir, "backups/projects", &with(&["db", "new"]))?;
        remove(dir, "git", &with(&["git", "past", "sent"]))?;
        remove(dir, "damaged", &care::set_aside(dir, file))?;
        // Where the checks ran, if this is somebody's own computer. They call their own projects by the name alone.
        let mut slots = vec![format!("{owner}@{name}")];
        if self.origin().is_none() && self.people.home("")? == owner {
            slots.push(name.into());
        }
        remove(dir, "slots", &slots)
    }
}

/// Nothing outside of the hub's own folder: each name is one name, and no link on the way there is followed.
fn remove(dir: &Path, below: &str, names: &[String]) -> Result<()> {
    let own = match Own::open(dir, below.as_ref()).map_err(std::io::Error::from) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        own => own?,
    };
    for name in names {
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(err!("internal", "{name:?} is no name of a file, so nothing is deleted.").status(500));
        }
        own.remove_all(name);
        plug::moment();
    }
    match own.names()?.iter().find(|name| names.contains(name)) {
        Some(left) => Err(err!("internal", "{} can't be deleted.", dir.join(below).join(left).display()).status(500)),
        None => Ok(()),
    }
}

impl crate::Memory {
    fn set_off(&self, is_off: bool) {
        self.off.store(is_off, Ordering::Relaxed);
        if is_off {
            *self.asked.lock() = None;
        }
        self.bell.ring([crate::Topic::Landing, crate::Topic::Tasks, crate::Topic::Checks]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::explain_plan;

    #[test]
    fn delete_old_query_uses_projects_gone_index() {
        let dir = tempfile::tempdir().unwrap();
        let people = People::open_or_mend(&dir.path().join("hub.db"), &dir.path().join("copy.db")).unwrap();
        people
            .read(|db| {
                let plan = explain_plan(db, OLD_PROJECTS_SQL, (now() - WEEK,));
                assert!(plan.contains("projects_gone"), "delete_old plan: {plan}");
                assert!(!plan.contains("SCAN projects"), "delete_old plan: {plan}");
                Ok(())
            })
            .unwrap();
    }
}
