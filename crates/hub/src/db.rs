//! SQLite: one connection writes, any number read at the same time.

use knujia_core::{Result, err, plug};
use parking_lot::Mutex;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Db {
    path: PathBuf,
    writer: Mutex<Connection>,
    /// The ones nobody uses right now. Whoever finds none opens another.
    readers: Mutex<Vec<Connection>>,
}

impl Db {
    /// Opens a database and brings its tables up to date. `steps` is everything that ever changed
    /// about them: a new step goes to the end, and an old one stays as it is.
    pub fn open(path: &Path, steps: &[&str]) -> Result<Db> {
        let mut writer = connect(path)?;
        let version: i64 = writer.pragma_query_one(None, "user_version")?;
        let done = usize::try_from(version).unwrap_or(usize::MAX);
        if done > steps.len() {
            return Err(err!("newer_data", "{} was written by a newer version of Knujia.", path.display()).status(500).next("Use the newer version. This one would damage it."));
        }
        for (i, step) in steps.iter().enumerate().skip(done) {
            let tx = writer.transaction_with_behavior(TransactionBehavior::Exclusive)?;
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        Ok(Db { path: path.into(), writer: Mutex::new(writer), readers: Mutex::default() })
    }

    /// Everything that is read inside belongs to the same moment.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let idle = self.readers.lock().pop();
        let db = idle.map_or_else(|| connect(&self.path), Ok)?;
        let tx = db.unchecked_transaction()?;
        let result = f(&tx);
        tx.finish()?;
        self.readers.lock().push(db);
        result
    }

    /// All or nothing, and one at a time. What can be worked out before belongs in [`Db::read`].
    pub fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self.writer.lock();
        let tx = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        plug::moment();
        tx.commit()?;
        plug::moment();
        Ok(result)
    }
}

fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.set_prepared_statement_cache_capacity(400);
    db.busy_timeout(Duration::from_secs(10))?;
    // Checkpoints go all the way to the disk (macOS doesn't do that otherwise), so losing power can
    // cost the last moment but never damages what was there before. That takes a tenth of a second
    // and more, and somebody waits for it: so not after every 30 landings, but after 250.
    db.execute_batch(
        "PRAGMA page_size = 8192; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA checkpoint_fullfsync = 1;
         PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 8000;",
    )?;
    Ok(db)
}
