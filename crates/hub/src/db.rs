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

pub struct Db {
    path: PathBuf,
    /// Which file that is.
    file: (u64, u64),
    writer: Mutex<Connection>,
    /// The ones nobody uses right now. Whoever finds none opens another.
    readers: Mutex<Vec<Connection>>,
}

impl Db {
    /// Opens a database and brings its tables up to date. `steps` is everything that ever changed
    /// about them: a new step goes to the end, and an old one stays as it is.
    pub fn open(path: &Path, steps: &[&str]) -> Result<Db> {
        let mut writer = connect(path).map_err(|e| if is_damaged(&e) { damaged(std::slice::from_ref(&e.message)) } else { e })?;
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
        Ok(Db { path: path.into(), file: file_at(path)?, writer: Mutex::new(writer), readers: Mutex::default() })
    }

    /// Another connection. If somebody has deleted the home, or put a copy in the place of the file, what is there
    /// now belongs to the next hub.
    fn connect(&self) -> Result<Connection> {
        if !file_at(&self.path).is_ok_and(|there| there == self.file) {
            return Err(err!("hub_down", "The data of this hub are not where they were.").status(503).next("Try again."));
        }
        connect(&self.path)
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
        self.write_then(f, |result| result)
    }

    /// The same. `then` takes over into memory what is committed, before anybody else can write. So
    /// memory has what was committed last, whatever fails and in whatever order.
    pub fn write_then<T, U>(&self, f: impl FnOnce(&Connection) -> Result<T>, then: impl FnOnce(T) -> U) -> Result<U> {
        let db = self.writer.lock();
        let tx = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        plug::moment();
        tx.commit()?;
        plug::moment();
        Ok(then(result))
    }

    /// Empties the log into the file.
    pub fn settle(&self) -> Result<()> {
        Ok(self.writer.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?)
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

/// Copies must not take the last room on the disk. Work needs that more.
pub const SPARE: u64 = 1 << 30;

/// How much room the disk has.
pub fn free(dir: &Path) -> Result<u64> {
    let disk = rustix::fs::statvfs(dir)?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
}

pub fn disk_full() -> Error {
    err!("disk_full", "The disk of the hub is full.").status(507).next("Make room there and try again. What was saved before is safe, and your files are where they were.")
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

fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.set_prepared_statement_cache_capacity(400);
    db.busy_timeout(Duration::from_secs(10))?;
    // Checkpoints go all the way to the disk (macOS doesn't do that otherwise), so losing power can
    // cost the last moment but never damages what was there before. That takes a tenth of a second
    // and more, and somebody waits for it: so not after every 30 landings, but after 250.
    // In our tests nobody pulls the plug, and hundreds of them at once would only wait for the disk.
    let safe = if cfg!(test) { "PRAGMA synchronous = OFF;" } else { "PRAGMA synchronous = FULL; PRAGMA checkpoint_fullfsync = 1;" };
    db.execute_batch(&format!(
        "PRAGMA page_size = 8192; PRAGMA journal_mode = WAL; {safe}
         PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 8000;",
    ))?;
    Ok(db)
}
