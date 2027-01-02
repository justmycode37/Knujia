//! SQLite: one connection writes, any number read at the same time.

use knujia_core::reply::some;
use knujia_core::{Error, Hash, Result, err, plug};
use parking_lot::Mutex;
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// So many connections stay open for the next ones who read. Each has a memory of its own.
const IDLE: usize = 8;

/// Durability pragmas for project and hub databases: checkpoints flush to disk.
const SYNC_FULL: &str = "PRAGMA synchronous = FULL; PRAGMA checkpoint_fullfsync = 1;";
/// Durability pragmas for disposable derived databases (such as the search index).
const SYNC_NORMAL: &str = "PRAGMA synchronous = NORMAL; PRAGMA checkpoint_fullfsync = 0;";
/// Durability pragmas for unit tests where nobody pulls the plug.
const SYNC_TEST: &str = "PRAGMA synchronous = OFF;";

pub struct Db {
    path: PathBuf,
    /// Which file that is.
    file: (u64, u64),
    /// Durability pragmas applied to every connection opened on this file.
    sync: &'static str,
    #[cfg(test)]
    prod_sync: &'static str,
    writer: Mutex<Connection>,
    /// The ones nobody uses right now. Whoever finds none opens another.
    readers: Mutex<Vec<Connection>>,
}

impl Db {
    /// Opens a database and brings its tables up to date. `steps` is everything that ever changed
    /// about them: a new step goes to the end, and an old one stays as it is.
    pub fn open(path: &Path, steps: &[&str]) -> Result<Db> {
        let sync = if cfg!(test) { SYNC_TEST } else { SYNC_FULL };
        Self::open_with_sync(path, steps, sync, SYNC_FULL)
    }

    /// Opens a disposable derived database (such as the search index) that is rebuilt on loss, so
    /// commits avoid per-transaction disk syncs.
    pub fn open_derived(path: &Path, steps: &[&str]) -> Result<Db> {
        let sync = if cfg!(test) { SYNC_TEST } else { SYNC_NORMAL };
        Self::open_with_sync(path, steps, sync, SYNC_NORMAL)
    }

    fn open_with_sync(path: &Path, steps: &[&str], sync: &'static str, #[cfg_attr(not(test), allow(unused_variables))] prod_sync: &'static str) -> Result<Db> {
        let mut writer = connect(path, sync).map_err(|e| if is_damaged(&e) { damaged(std::slice::from_ref(&e.message)) } else { e })?;
        let version: i64 = writer.pragma_query_one(None, "user_version")?;
        let done = usize::try_from(version).unwrap_or(usize::MAX);
        if done > steps.len() {
            return Err(err!("newer_data", "{} was written by a newer version of Knujia.", path.file_name().unwrap_or_default().display()).status(500).next("Use the newer version. This one would damage it."));
        }
        // For steps that make old hashes into what is kept today: see `people::kept`.
        writer.create_scalar_function("again", 1, FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_UTF8, |given| Ok(given.get::<Option<Hash>>(0)?.map(|hash| Hash::of(&hash.0))))?;
        for (i, step) in steps.iter().enumerate().skip(done) {
            let tx = writer.transaction_with_behavior(TransactionBehavior::Exclusive)?;
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        Ok(Db {
            path: path.into(),
            file: file_at(path)?,
            sync,
            #[cfg(test)]
            prod_sync,
            writer: Mutex::new(writer),
            readers: Mutex::default(),
        })
    }

    /// Another connection. If somebody has deleted the home, or put a copy in the place of the file, what is there
    /// now belongs to the next hub.
    fn connect(&self) -> Result<Connection> {
        if !file_at(&self.path).is_ok_and(|there| there == self.file) {
            return Err(err!("hub_down", "The data of this hub are not where they were.").status(503).next("Try again."));
        }
        connect(&self.path, self.sync)
    }

    /// Everything that is read inside belongs to the same moment.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let idle = self.readers.lock().pop();
        let db = idle.map_or_else(|| self.connect(), Ok)?;
        let tx = db.unchecked_transaction()?;
        let result = f(&tx);
        tx.finish()?;
        let mut idle = self.readers.lock();
        if idle.len() < IDLE {
            idle.push(db);
        }
        result
    }

    /// All or nothing, and one at a time. What can be worked out before belongs in [`Db::read`].
    pub fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.write_then(|| Ok(()), f, |result| result)
    }

    /// The same. `then` takes over into memory what is committed, before anybody else can write. So
    /// memory has what was committed last, whatever fails and in whatever order. Whoever has to wait longer than a
    /// moment asks `may_wait` again and again.
    pub fn write_then<T, U>(&self, may_wait: impl Fn() -> Result<()>, f: impl FnOnce(&Connection) -> Result<T>, then: impl FnOnce(T) -> U) -> Result<U> {
        let db = loop {
            match self.writer.try_lock_for(Duration::from_secs(1)) {
                Some(db) => break db,
                None => may_wait()?,
            }
        };
        let tx = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)?;
        let result = f(&tx).map_err(if_full)?;
        plug::moment();
        tx.commit().map_err(|e| if_full(e.into()))?;
        plug::moment();
        Ok(then(result))
    }

    /// Empties the log into the file.
    pub fn settle(&self) -> Result<()> {
        Ok(self.writer.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?)
    }

    #[cfg(test)]
    pub(crate) fn apply_sync(&self, pragmas: &str) -> Result<()> {
        self.writer.lock().execute_batch(pragmas)?;
        for reader in self.readers.lock().iter() {
            reader.execute_batch(pragmas)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn apply_prod_sync(&self) -> Result<()> {
        self.apply_sync(self.prod_sync)
    }

    /// Writes the file once more, without what was deleted: that stays in there otherwise, until something else
    /// needs the room. Nobody else can write meanwhile.
    pub fn rewrite(&self) -> Result<()> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        // It goes through the log, and is there twice for a moment.
        if free(dir)? < 2 * std::fs::metadata(&self.path)?.len() + SPARE {
            return Err(disk_full());
        }
        let db = self.writer.lock();
        db.execute_batch("VACUUM")?;
        // Somebody may still be reading the old one.
        match db.query_one("PRAGMA wal_checkpoint(TRUNCATE)", (), |row| row.get::<_, bool>(0))? {
            true => Err(err!("busy", "Somebody is still reading.").status(503).next("Try again.")),
            false => Ok(()),
        }
    }

    /// Gives the disk back what was deleted. Only a file that was made with this can do it.
    pub fn shrink(&self, stopped: &dyn Fn() -> bool) -> Result<()> {
        let free: i64 = self.read(|db| Ok(db.pragma_query_value(None, "freelist_count", |row| row.get(0))?))?;
        for _ in (0..free).step_by(PAGES).take_while(|_| !stopped()) {
            // It goes one page further each time somebody asks for the next row.
            self.write(|db| {
                let mut work = db.prepare(&format!("PRAGMA incremental_vacuum({PAGES})"))?;
                let mut rows = work.query(())?;
                while rows.next()?.is_some() {}
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Writes everything into one new file, in one step, while others go on.
    pub fn copy_to(&self, file: &Path) -> Result<()> {
        let dir = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let size = std::fs::metadata(&self.path)?.len();
        if free(dir)? < size + SPARE {
            return Err(disk_full());
        }
        let new = file.with_extension("new");
        // Left over from a hub that was killed.
        _ = std::fs::remove_file(&new);
        self.connect()?.execute("VACUUM INTO ?1", (new.to_str(),))?;
        std::fs::File::open(&new)?.sync_all()?;
        std::fs::rename(&new, file)?;
        Ok(std::fs::File::open(dir)?.sync_all()?)
    }
}

/// So many pages at a time: others want to write too.
const PAGES: usize = 500;

/// Copies must not take the last room on the disk. Work needs that more.
pub const SPARE: u64 = 1 << 30;

/// How much room the disk has.
pub fn free(dir: &Path) -> Result<u64> {
    let disk = rustix::fs::statvfs(dir)?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
}

/// How large the disk is.
pub fn size(dir: &Path) -> Result<u64> {
    let disk = rustix::fs::statvfs(dir)?;
    Ok(disk.f_blocks.saturating_mul(disk.f_frsize))
}

pub fn disk_full() -> Error {
    err!("disk_full", "The disk of the hub is full.").status(507).next("Make room there and try again. What was saved before is safe, and your files are where they were.")
}

/// What SQLite and the system say about that, in our words.
pub fn if_full(error: Error) -> Error {
    let is_full = error.is("internal") && ["disk is full", "No space left"].iter().any(|sign| error.message.contains(sign));
    if is_full { disk_full() } else { error }
}

/// What SQLite says about a file that isn't what it was.
pub fn is_damaged(error: &Error) -> bool {
    error.is("damaged") || error.message.contains("malformed") || error.message.contains("not a database")
}

pub fn damaged(problems: &[String]) -> Error {
    let next = "knujia restore <project> brings back the last good copy. What is damaged stays next to it.";
    err!("damaged", "The hub's data are damaged: {}.", some(problems, 5)).status(500).next(next)
}

fn file_at(path: &Path) -> std::io::Result<(u64, u64)> {
    std::fs::metadata(path).map(|file| (file.dev(), file.ino()))
}

fn connect(path: &Path, safe: &str) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.set_prepared_statement_cache_capacity(400);
    db.busy_timeout(Duration::from_secs(10))?;
    // Checkpoints go all the way to the disk (macOS doesn't do that otherwise), so losing power can
    // cost the last moment but never damages what was there before. That takes a tenth of a second
    // and more, and somebody waits for it: so not after every 30 landings, but after 250.
    // In our tests nobody pulls the plug, and hundreds of them at once would only wait for the disk.
    db.execute_batch(&format!(
        "PRAGMA page_size = 8192; PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL; {safe}
         PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 8000;",
    ))?;
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_deleted_goes_back_to_the_disk_and_a_copy_can_do_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let [first, copy] = ["first.db", "copy.db"].map(|name| dir.path().join(name));
        let size = |path: &Path| std::fs::metadata(path).unwrap().len();
        let fill = "INSERT INTO t SELECT zeroblob(1000000) FROM (VALUES (1), (2), (3), (4), (5), (6), (7), (8))";
        let empty = |db: &Db, path: &Path| {
            db.write(|tx| Ok(tx.execute("DELETE FROM t", ())?)).unwrap();
            db.shrink(&|| false).unwrap();
            db.settle().unwrap();
            assert!(size(path) < 100_000, "{} takes {}", path.display(), size(path));
        };
        let db = Db::open(&first, &["CREATE TABLE t (data BLOB)"]).unwrap();
        db.write(|tx| Ok(tx.execute(fill, ())?)).unwrap();
        db.settle().unwrap();
        assert!(size(&first) > 8_000_000);
        db.copy_to(&copy).unwrap();
        empty(&db, &first);
        empty(&Db::open(&copy, &["CREATE TABLE t (data BLOB)"]).unwrap(), &copy);
    }

    #[test]
    fn open_keeps_full_sync_while_open_derived_uses_normal_sync() {
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("project.db");
        let index_path = dir.path().join("project.index");
        let step = ["CREATE TABLE t (v INTEGER)"];

        let main_db = Db::open(&main_path, &step).unwrap();
        let derived_db = Db::open_derived(&index_path, &step).unwrap();
        assert_eq!(main_db.prod_sync, SYNC_FULL);
        assert_eq!(derived_db.prod_sync, SYNC_NORMAL);

        // Verify production pragmas on both writer and freshly opened reader connections.
        let main_prod = Db::open_with_sync(&dir.path().join("prod_main.db"), &step, SYNC_FULL, SYNC_FULL).unwrap();
        let derived_prod = Db::open_with_sync(&dir.path().join("prod_index.db"), &step, SYNC_NORMAL, SYNC_NORMAL).unwrap();

        let pragmas = |db: &Db| -> ((i64, i64), (i64, i64)) {
            let w_sync: i64 = db.writer.lock().pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
            let w_full: i64 = db.writer.lock().pragma_query_value(None, "checkpoint_fullfsync", |r| r.get(0)).unwrap();
            let reader = db
                .read(|conn| {
                    let s: i64 = conn.pragma_query_value(None, "synchronous", |r| r.get(0))?;
                    let f: i64 = conn.pragma_query_value(None, "checkpoint_fullfsync", |r| r.get(0))?;
                    Ok((s, f))
                })
                .unwrap();
            ((w_sync, w_full), reader)
        };
        // SQLite PRAGMA synchronous: 0 = OFF, 1 = NORMAL, 2 = FULL.
        assert_eq!(pragmas(&main_prod), ((2, 1), (2, 1)));
        assert_eq!(pragmas(&derived_prod), ((1, 0), (1, 0)));

        // Derived DB supports normal writes, reads, and reopen.
        derived_db.write(|tx| Ok(tx.execute("INSERT INTO t (v) VALUES (42)", ()).map(drop)?)).unwrap();
        assert_eq!(derived_db.read(|tx| Ok(tx.query_row("SELECT v FROM t", (), |r| r.get::<_, i64>(0))?)).unwrap(), 42);
        drop(derived_db);
        let reopened = Db::open_derived(&index_path, &step).unwrap();
        assert_eq!(reopened.read(|tx| Ok(tx.query_row("SELECT v FROM t", (), |r| r.get::<_, i64>(0))?)).unwrap(), 42);
    }
}
