//! Which files, changes, tasks and messages have a word in them.
//!
//! The index only says where to look. What an agent gets to read always comes from the snapshot
//! itself, so an index that is behind can miss something new, but never says what isn't so. It has a
//! file of its own beside the project: nobody waits for it when they save or land, and whoever
//! deletes it loses nothing.

use super::*;
use crate::db::Db;
use crate::project::Project;
use knujia_core::diff::MAX_TEXT;
use knujia_core::objects::{Delta, portion};
use parking_lot::{Mutex, RwLock};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const STEPS: &[&str] = &[
    "CREATE VIRTUAL TABLE words USING fts5(text, content='', contentless_delete=1, detail=none, tokenize=\"unicode61 remove_diacritics 0 tokenchars '_'\");
     CREATE VIRTUAL TABLE vocabulary USING fts5vocab(words, 'row');
     CREATE TABLE state (id INTEGER PRIMARY KEY, value TEXT NOT NULL);",
    // Names as long as a sentence weren't in it: it begins anew.
    "INSERT INTO words (words) VALUES ('delete-all');
     DELETE FROM state;",
];

/// What a row is about. Together with an id it makes the number of the row, so that each kind can be
/// searched alone, the newest first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    File = 0,
    Change = 1,
    Task = 2,
    Message = 3,
}

const IDS: i64 = 1 << 48;

/// How to read what was said: ids, and texts, after the last one that is known. Tasks change, so for
/// them it is the last one of a moment.
const TEXTS: [(Kind, &str); 3] = [
    (Kind::Change, "SELECT 0, id, agent || ' ' || summary || ' ' || why || ' ' || ruled_out || ' ' || people FROM changes WHERE ?1 = 0 AND id > ?2 ORDER BY id LIMIT 1000"),
    (Kind::Message, "SELECT 0, id, sender || ' ' || text FROM messages WHERE ?1 = 0 AND id > ?2 ORDER BY id LIMIT 1000"),
    (Kind::Task, "SELECT updated, id, title || ' ' || spec || ' ' || result FROM tasks WHERE (updated, id) > (?1, ?2) ORDER BY updated, id LIMIT 1000"),
];

/// How far the index has come. If it was written by a hub that had another one, it is made anew.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct State {
    /// The snapshot whose files are in it.
    tree: Hash,
    /// The one it is on its way to, and the last path that is done.
    to: Hash,
    done: String,
    /// The last of each of the [`TEXTS`].
    texts: [(i64, i64); 3],
}

impl Default for State {
    fn default() -> State {
        State { tree: *EMPTY_TREE, to: *EMPTY_TREE, done: String::new(), texts: [(0, 0); 3] }
    }
}

pub struct Index {
    path: PathBuf,
    db: RwLock<Db>,
    /// Only one at a time brings it up to date. The others take it as it is.
    busy: Mutex<()>,
}

/// Files that are read in one go.
const BATCH: usize = 100;
/// So many new files come when a project is brought in.
const MANY: usize = 5000;

impl Index {
    pub fn open(project: &Path) -> Result<Index> {
        let path = project.with_extension("index");
        let db = Db::open(&path, STEPS).or_else(|_| anew(&path))?;
        Ok(Index { path, db: RwLock::new(db), busy: Mutex::default() })
    }

    /// Whatever is wrong with it, a new one is as good.
    fn repair(&self) -> Result<()> {
        *self.db.write() = anew(&self.path)?;
        Ok(())
    }

    /// It begins anew, as words that are deleted from it stay in its file.
    pub fn renew(&self) -> Result<()> {
        let _busy = self.busy.lock();
        self.repair()
    }

    /// The snapshot whose files are in the index.
    pub fn tree(&self) -> Result<Hash> {
        Ok(self.state()?.tree)
    }

    fn state(&self) -> Result<State> {
        let state = self.db.read().read(|db| Ok(db.query_row("SELECT value FROM state", (), |row| row.get::<_, Json<State>>(0)).optional()?));
        match state {
            Ok(state) => Ok(state.unwrap_or_default().0),
            Err(_) => self.repair().map(|()| State::default()),
        }
    }

    /// Brings the index up to date, or as far as it gets in this time.
    pub fn catch_up(&self, project: &Project, time: Duration) -> Result<()> {
        let end = Instant::now() + time;
        let Some(_busy) = self.busy.try_lock() else { return Ok(()) };
        let mut state = self.state()?;
        if self.texts(project, &mut state, end).and_then(|()| self.files(project, &mut state, end)).is_err() {
            self.repair()?;
        }
        Ok(())
    }

    fn files(&self, project: &Project, state: &mut State, end: Instant) -> Result<()> {
        let head = project.read(|view| view.head())?.tree;
        loop {
            if state.tree == state.to {
                if state.to == head {
                    return Ok(());
                }
                (state.to, state.done) = (head, String::new());
            }
            let deltas = project.read(|view| diff_trees(view, state.tree, state.to))?;
            let mut left = &deltas[deltas.partition_point(|d| d.path <= state.done)..];
            while !left.is_empty() {
                if Instant::now() > end {
                    return Ok(());
                }
                let texts = project.read(|view| {
                    // What is too large for a text has no words, so nobody needs to load it.
                    let size = |d: &Delta| Ok::<_, Error>(d.after.map(|file| view.size(file.hash)).transpose()?.filter(|size| *size <= MAX_TEXT as u64));
                    let mut texts = vec![];
                    for d in portion(&left[..left.len().min(BATCH)], |d| Ok(size(d)?.unwrap_or(0)))? {
                        let id: Option<i64> = view.value("SELECT id FROM paths WHERE path = ?1", (&d.path,))?;
                        let text = d.after.map(|file| if size(d)?.is_some() { shown(view, file) } else { Ok(Arc::default()) }).transpose()?;
                        texts.push((id, &*d.path, text));
                    }
                    Ok(texts)
                })?;
                state.done = left[texts.len() - 1].path.clone();
                left = &left[texts.len()..];
                let rows: Vec<_> = texts.into_par_iter().filter_map(|(id, path, text)| Some((row(Kind::File, id?), text.map(|text| file_words(path, &text)).unwrap_or_default()))).collect();
                self.write(&rows, state)?;
            }
            state.tree = state.to;
            self.write(&[], state)?;
            if deltas.len() > MANY {
                // Bringing together what was written bit by bit makes it a third smaller.
                self.db.read().write(|db| Ok(db.execute("INSERT INTO words (words) VALUES ('optimize')", ()).map(drop)?))?;
            }
        }
    }

    fn texts(&self, project: &Project, state: &mut State, end: Instant) -> Result<()> {
        for (i, (kind, sql)) in TEXTS.into_iter().enumerate() {
            // At least once, however little time there is: what was just said has to be found.
            loop {
                let found = project.read(|view| view.rows::<(i64, i64, String)>(sql, state.texts[i]))?;
                let Some(last) = found.last() else { break };
                state.texts[i] = (last.0, last.1);
                let rows: Vec<_> = found.iter().map(|(_, id, text)| (row(kind, *id), distinct(words::of(text)))).collect();
                self.write(&rows, state)?;
                if Instant::now() > end {
                    break;
                }
            }
        }
        Ok(())
    }

    fn write(&self, rows: &[(i64, String)], state: &State) -> Result<()> {
        self.db.read().write(|db| {
            let (mut delete, mut insert) = (db.prepare_cached("DELETE FROM words WHERE rowid = ?1")?, db.prepare_cached("INSERT INTO words (rowid, text) VALUES (?1, ?2)")?);
            for (id, text) in rows {
                delete.execute((id,))?;
                if !text.is_empty() {
                    insert.execute((id, text))?;
                }
            }
            db.execute("INSERT OR REPLACE INTO state (id, value) VALUES (1, ?1)", (Json(state),))?;
            Ok(())
        })
    }

    /// The ids of what has all of these words, the newest first.
    pub fn find(&self, kind: Kind, all: &[String], most: usize) -> Result<Vec<i64>> {
        if all.is_empty() {
            return Ok(vec![]);
        }
        let ask = all.iter().map(|word| if let Some(start) = word.strip_suffix('*') { format!("\"{start}\"*") } else { format!("\"{word}\"") }).collect::<Vec<_>>().join(" AND ");
        let found = self.db.read().read(|db| {
            let mut statement = db.prepare_cached("SELECT rowid FROM words WHERE words MATCH ?1 AND rowid BETWEEN ?2 AND ?3 ORDER BY rowid DESC LIMIT ?4")?;
            let rows = statement.query_map((&ask, row(kind, 0), row(kind, IDS - 1), most as i64), |row| row.get::<_, i64>(0))?;
            Ok(rows.map(|id| id.map(|id| id % IDS)).collect::<rusqlite::Result<Vec<_>>>()?)
        });
        // It comes back with the next look, or with the next tick.
        found.or_else(|_| self.repair().map(|()| vec![]))
    }

    /// Words in the index that begin like this.
    pub fn like(&self, start: &str) -> Result<Vec<String>> {
        self.db.read().read(|db| {
            let mut statement = db.prepare_cached("SELECT term FROM vocabulary WHERE term >= ?1 AND term < ?2 LIMIT 20000")?;
            Ok(statement.query_map((start, format!("{start}\u{10ffff}")), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }
}

fn anew(path: &Path) -> Result<Db> {
    for end in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(end);
        if let Err(e) = std::fs::remove_file(&file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    Db::open(path, STEPS)
}

fn row(kind: Kind, id: i64) -> i64 {
    kind as i64 * IDS + id
}

/// Everything a file can be found by.
fn file_words(path: &str, text: &[u8]) -> String {
    let mut found = words::of(path);
    found.extend(path.split('/').map(words::path_part));
    found.extend(path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map(|(stem, _)| words::path_part(stem)));
    found.extend(path.match_indices('/').map(|(at, _)| words::path(&path[..at])).chain([words::path(path)]));
    if is_text(text) {
        found.extend(words::of(&readable(text)));
        for name in knujia_code::outline(path, text).iter().filter_map(|s| words::last_name(&s.name)) {
            found.push(words::defines(name));
            found.extend(words::of(name).iter().map(|word| words::in_name(word)));
        }
    }
    distinct(found)
}

/// Data can have a different word in every line. Nobody looks for all of them.
const MOST_WORDS: usize = 20_000;

fn distinct(words: Vec<String>) -> String {
    let words: BTreeSet<String> = words.into_iter().collect();
    words.into_iter().take(MOST_WORDS).collect::<Vec<_>>().join(" ")
}
