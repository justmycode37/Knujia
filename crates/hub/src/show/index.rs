//! Which files, changes, tasks and messages have a word in them.
//!
//! The index only says where to look. What an agent gets to read always comes from the snapshot
//! itself, so an index that is behind can miss something new, but never says what isn't so. It has a
//! file of its own beside the project: nobody waits for it when they save or land, and whoever
//! deletes it loses nothing.

use super::{readable, words};
use crate::db::Db;
use crate::project::Project;
use crate::rows::Json;
use knujia_core::diff::is_text;
use knujia_core::objects::{EMPTY_TREE, Source, diff_trees};
use knujia_core::{Hash, Result};
use parking_lot::{Mutex, RwLock};
use rayon::prelude::*;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const STEPS: &[&str] = &["
    CREATE VIRTUAL TABLE words USING fts5(text, content='', contentless_delete=1, detail=none, tokenize=\"unicode61 remove_diacritics 0 tokenchars '_'\");
    CREATE VIRTUAL TABLE vocabulary USING fts5vocab(words, 'row');
    CREATE TABLE state (id INTEGER PRIMARY KEY, value TEXT NOT NULL);
"];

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

/// How far the index has come.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct State {
    /// The snapshot whose files are in it.
    tree: Hash,
    /// The one it is on its way to, and the last path that is done.
    to: Hash,
    done: String,
    change: i64,
    message: i64,
    /// Tasks change, so for them it is a time, and the last one of that moment.
    task: (i64, i64),
}

impl Default for State {
    fn default() -> State {
        State { tree: *EMPTY_TREE, to: *EMPTY_TREE, done: String::new(), change: 0, message: 0, task: (0, 0) }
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
/// Rows of other tables that are read in one go.
const ROWS: usize = 1000;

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
        let head = project.read(|view| {
            if !view.has(state.tree, true)? || !view.has(state.to, true)? {
                return Err(knujia_core::err!("unknown_snapshot", "The index belongs to another project."));
            }
            Ok(view.head()?.tree)
        })?;
        loop {
            if state.tree == state.to {
                if state.to == head {
                    return Ok(());
                }
                (state.to, state.done) = (head, String::new());
            }
            let deltas = project.read(|view| diff_trees(view, state.tree, state.to))?;
            let left = &deltas[deltas.partition_point(|d| d.path <= state.done)..];
            for batch in left.chunks(BATCH) {
                if Instant::now() > end {
                    return Ok(());
                }
                let texts = project.read(|view| {
                    let mut texts = vec![];
                    for d in batch {
                        let id: Option<i64> = view.value("SELECT id FROM paths WHERE path = ?1", (&d.path,))?;
                        texts.push((id, &*d.path, d.after.map(|file| view.blob(file.hash)).transpose()?));
                    }
                    Ok(texts)
                })?;
                let rows: Vec<_> = texts.into_par_iter().filter_map(|(id, path, text)| Some((row(Kind::File, id?), text.map(|text| file_words(path, &text)).unwrap_or_default()))).collect();
                state.done = batch.last().map(|d| d.path.clone()).unwrap_or_default();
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
        loop {
            let mut rows: Vec<(i64, String)> = vec![];
            let mut add = |kind, id, text: String| rows.push((row(kind, id), distinct(words::of(&text))));
            project.read(|view| {
                let most = ROWS as i64;
                let changes = "SELECT id, agent || ' ' || summary || ' ' || why || ' ' || ruled_out || ' ' || people FROM changes WHERE id > ?1 ORDER BY id LIMIT ?2";
                for (id, text) in view.rows::<(i64, String)>(changes, (state.change, most))? {
                    add(Kind::Change, id, text);
                    state.change = id;
                }
                for (id, text) in view.rows::<(i64, String)>("SELECT id, sender || ' ' || text FROM messages WHERE id > ?1 ORDER BY id LIMIT ?2", (state.message, most))? {
                    add(Kind::Message, id, text);
                    state.message = id;
                }
                let tasks = "SELECT id, title || ' ' || spec || ' ' || wish || ' ' || result, updated FROM tasks WHERE (updated, id) > (?1, ?2) ORDER BY updated, id LIMIT ?3";
                for (id, text, updated) in view.rows::<(i64, String, i64)>(tasks, (state.task.0, state.task.1, most))? {
                    add(Kind::Task, id, text);
                    state.task = (updated, id);
                }
                Ok(())
            })?;
            if !rows.is_empty() {
                self.write(&rows, state)?;
            }
            // At least once, however little time there is: what was just said has to be found.
            if rows.len() < ROWS || Instant::now() > end {
                return Ok(());
            }
        }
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
    found.push(words::file_name(path));
    found.extend(path.split('/').rev().skip(1).map(words::dir_name));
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
