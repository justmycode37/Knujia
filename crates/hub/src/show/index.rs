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
use knujia_core::objects::{Delta, PORTION};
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
    /// Cached tree diff `(from, to, deltas)` kept across sliced catch-up calls.
    pending: Mutex<Option<(Hash, Hash, Vec<Delta>)>>,
    #[cfg(test)]
    diff_calls: std::sync::atomic::AtomicUsize,
}

/// Files that are read in one go (still bounded in memory by [`PORTION`]).
const BATCH: usize = 1000;
/// So many new files come when a project is brought in.
const MANY: usize = 5000;

impl Index {
    pub fn open(project: &Path) -> Result<Index> {
        let path = project.with_extension("index");
        let db = Db::open_derived(&path, STEPS).or_else(|_| anew(&path))?;
        Ok(Index {
            path,
            db: RwLock::new(db),
            busy: Mutex::default(),
            pending: Mutex::default(),
            #[cfg(test)]
            diff_calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Whatever is wrong with it, a new one is as good.
    fn repair(&self) -> Result<()> {
        *self.pending.lock() = None;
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
                    *self.pending.lock() = None;
                    return Ok(());
                }
                (state.to, state.done) = (head, String::new());
            }
            let cached = self.pending.lock().take().filter(|(from, to, _)| *from == state.tree && *to == state.to);
            let deltas = match cached {
                Some((_, _, deltas)) => deltas,
                None => {
                    #[cfg(test)]
                    self.diff_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    project.read(|view| diff_trees(view, state.tree, state.to))?
                }
            };
            let mut left = &deltas[deltas.partition_point(|d| d.path <= state.done)..];
            while !left.is_empty() {
                if Instant::now() > end {
                    *self.pending.lock() = Some((state.tree, state.to, deltas));
                    return Ok(());
                }
                let texts = project.read(|view| {
                    let mut room = PORTION;
                    let mut texts = vec![];
                    for d in &left[..left.len().min(BATCH)] {
                        // What is too large for a text has no words, so nobody needs to load it.
                        let small = d.after.map(|file| view.size(file.hash)).transpose()?.filter(|&size| size <= MAX_TEXT as u64);
                        let next = room.checked_sub(small.unwrap_or(0));
                        if next.is_none() && !texts.is_empty() {
                            break;
                        }
                        let id: Option<i64> = view.value("SELECT id FROM paths WHERE path = ?1", (&d.path,))?;
                        let text = id.and(d.after).map(|file| if small.is_some() { shown(view, file) } else { Ok(Arc::default()) }).transpose()?;
                        texts.push((id, &*d.path, d.before.is_some(), text));
                        let Some(rest) = next else { break };
                        room = rest;
                    }
                    Ok(texts)
                })?;
                let taken = texts.len();
                state.done = left[taken - 1].path.clone();
                left = &left[taken..];
                if left.is_empty() {
                    state.tree = state.to;
                }
                let rows: Vec<_> = texts
                    .into_par_iter()
                    .map_init(words::Words::default, |bag, (id, path, replace, text)| {
                        Some((row(Kind::File, id?), replace, text.map(|text| file_words_with(bag, path, &text)).unwrap_or_default()))
                    })
                    .flatten()
                    .collect();
                self.write(&rows, state)?;
            }
            if state.tree != state.to {
                state.tree = state.to;
                self.write(&[], state)?;
            }
            if deltas.len() > MANY {
                // Bringing together what was written bit by bit makes it a third smaller.
                self.db.read().write(|db| Ok(db.execute("INSERT INTO words (words) VALUES ('optimize')", ()).map(drop)?))?;
            }
        }
    }

    fn texts(&self, project: &Project, state: &mut State, end: Instant) -> Result<()> {
        let mut bag = words::Words::default();
        for (i, (kind, sql)) in TEXTS.into_iter().enumerate() {
            // At least once, however little time there is: what was just said has to be found.
            loop {
                let found = project.read(|view| view.rows::<(i64, i64, String)>(sql, state.texts[i]))?;
                let Some(last) = found.last() else { break };
                state.texts[i] = (last.0, last.1);
                let rows: Vec<_> = found
                    .iter()
                    .map(|(_, id, text)| {
                        bag.push_text(text);
                        (row(kind, *id), true, bag.finish(MOST_WORDS))
                    })
                    .collect();
                self.write(&rows, state)?;
                if Instant::now() > end {
                    break;
                }
            }
        }
        Ok(())
    }

    fn write(&self, rows: &[(i64, bool, String)], state: &State) -> Result<()> {
        self.db.read().write(|db| {
            let mut delete = db.prepare_cached("DELETE FROM words WHERE rowid = ?1")?;
            let mut insert = db.prepare_cached("INSERT INTO words (rowid, text) VALUES (?1, ?2)")?;
            for (id, replace, text) in rows {
                if *replace {
                    delete.execute((id,))?;
                }
                if !text.is_empty() {
                    insert.execute((id, text))?;
                }
            }
            db.prepare_cached("INSERT OR REPLACE INTO state (id, value) VALUES (1, ?1)")?.execute((Json(state),))?;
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
    Db::open_derived(path, STEPS)
}

fn row(kind: Kind, id: i64) -> i64 {
    kind as i64 * IDS + id
}

/// Everything a file can be found by, reusing `bag`'s buffers across files.
fn file_words_with(bag: &mut words::Words, path: &str, text: &[u8]) -> String {
    bag.push_text(path);
    for part in path.split('/') {
        bag.push_path_part(part);
    }
    if let Some((stem, _)) = path.rsplit('/').next().and_then(|name| name.rsplit_once('.')) {
        bag.push_path_part(stem);
    }
    for (at, _) in path.match_indices('/') {
        bag.push_path(&path[..at]);
    }
    bag.push_path(path);
    if is_text(text) {
        bag.push_text(&readable(text));
        for name in knujia_code::outline(path, text).iter().filter_map(|s| words::last_name(&s.name)) {
            bag.push_defines(name);
            bag.push_in_name(name);
        }
    }
    bag.finish(MOST_WORDS)
}

#[cfg(test)]
fn file_words(path: &str, text: &[u8]) -> String {
    file_words_with(&mut words::Words::default(), path, text)
}

/// Data can have a different word in every line. Nobody looks for all of them.
const MOST_WORDS: usize = 20_000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Tx;
    use knujia_core::objects::{Draft, Edits, FileRef, Kind as FileKind};
    use std::sync::atomic::Ordering;

    // --- Reference oracle implementations (verbatim pre-optimization semantics) ---

    fn ref_parts(name: &str) -> Vec<&str> {
        let mut parts = vec![];
        let mut start = 0;
        let mut before = '_';
        let mut chars = name.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let next = chars.peek().map_or('_', |(_, c)| *c);
            if c == '_' || c.is_uppercase() && (before.is_lowercase() || before.is_numeric() || before.is_uppercase() && next.is_lowercase()) {
                parts.push(&name[start..at]);
                start = at + usize::from(c == '_');
            }
            before = c;
        }
        parts.push(&name[start..]);
        parts.retain(|part| !part.is_empty());
        parts
    }

    fn ref_stem(word: &str) -> String {
        let is_whole = word.len() < 4 || !word.is_ascii() || ["ss", "us", "is"].iter().any(|end| word.ends_with(end));
        let without = |end: &&str| word.strip_suffix(end).filter(|rest| rest.len() >= 3 && !is_whole);
        let Some(stem) = ["ies", "ings", "ing", "ed", "es", "s", "e", "y"].iter().find_map(without) else { return word.into() };
        match stem.as_bytes() {
            [.., _, a, b] if a == b && !b"lsz".contains(b) && word.ends_with(['g', 'd']) => stem[..stem.len() - 1].into(),
            _ => stem.into(),
        }
    }

    fn ref_of(text: &str) -> Vec<String> {
        let mut out = vec![];
        let mut seen = HashSet::new();
        for name in words::names(text).filter(|name| seen.insert(*name)) {
            let parts = ref_parts(name);
            if parts.len() > 1 || name.contains('_') {
                out.push(name.to_lowercase());
            }
            out.extend(parts.into_iter().map(|part| ref_stem(&part.to_lowercase())));
        }
        out
    }

    fn ref_distinct(words: Vec<String>) -> String {
        let words: BTreeSet<String> = words.into_iter().collect();
        words.into_iter().take(MOST_WORDS).collect::<Vec<_>>().join(" ")
    }

    fn ref_file_words(path: &str, text: &[u8]) -> String {
        let mut found = ref_of(path);
        found.extend(path.split('/').map(words::path_part));
        found.extend(path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map(|(stem, _)| words::path_part(stem)));
        found.extend(path.match_indices('/').map(|(at, _)| words::path(&path[..at])).chain([words::path(path)]));
        if is_text(text) {
            found.extend(ref_of(&readable(text)));
            for name in knujia_code::outline(path, text).iter().filter_map(|s| words::last_name(&s.name)) {
                found.push(words::defines(name));
                found.extend(ref_of(name).iter().map(|word| words::in_name(word)));
            }
        }
        ref_distinct(found)
    }

    // --- Test project helpers ---

    fn commit_files(project: &Project, edits: &[(&str, Option<(FileKind, Vec<u8>)>)]) -> Hash {
        project
            .write(|tx| {
                let base = tx.head()?.tree;
                let tree = apply_files(tx, base, edits);
                tx.add_change(Change { summary: "edit".into(), ..Change::new(ChangeKind::Land, tree) })?;
                Ok(tree)
            })
            .unwrap()
    }

    fn apply_files(tx: &Tx, base: Hash, entries: &[(&str, Option<(FileKind, Vec<u8>)>)]) -> Hash {
        let mut draft = Draft::new(&**tx);
        let mut edits = Edits::new();
        for (path, entry) in entries {
            let file = entry.as_ref().map(|(kind, data)| FileRef { kind: *kind, hash: draft.put_blob(data.clone()) });
            edits.insert((*path).to_string(), file);
        }
        let tree = draft.apply(base, &edits).unwrap().tree;
        let packed = tx.pack(draft.new).unwrap();
        assert!(tx.put(&packed).unwrap());
        tree
    }

    fn indexed_vocab(index: &Index) -> Vec<String> {
        index
            .db
            .read()
            .read(|db| {
                let mut stmt = db.prepare("SELECT term FROM vocabulary ORDER BY term")?;
                Ok(stmt.query_map((), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    fn indexed_terms_for_kind(index: &Index, kind: Kind) -> BTreeMap<i64, Vec<String>> {
        let vocab = indexed_vocab(index);
        let mut by_id: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        for term in vocab {
            for id in index.find(kind, std::slice::from_ref(&term), 10_000).unwrap() {
                by_id.entry(id).or_default().push(term.clone());
            }
        }
        by_id
    }

    fn path_id(project: &Project, path: &str) -> i64 {
        project.read(|view| view.value("SELECT id FROM paths WHERE path = ?1", (path,))).unwrap().unwrap()
    }

    fn catch_up_sliced(project: &Project, initial_slice: Duration) -> usize {
        let head = project.read(|view| view.head()).unwrap().tree;
        let mut calls = 0;
        let mut slice = initial_slice;
        while project.index.tree().unwrap() != head {
            let before = project.index.state().unwrap();
            project.index.catch_up(project, slice).unwrap();
            calls += 1;
            let after = project.index.state().unwrap();
            if after.tree == before.tree && after.to == before.to && after.done == before.done {
                // Busy machine: back off until at least one batch finishes so tests never hang.
                slice = (slice * 2).max(Duration::from_millis(1)).min(Duration::from_secs(5));
            } else {
                slice = initial_slice;
            }
        }
        calls
    }

    fn realistic_rust_source(i: usize) -> String {
        format!(
            "//! Module {i}: handles HTTPServer2 requests, changedForYou updates, and policy checks.\n\
             use std::collections::BTreeMap;\n\
             \n\
             pub struct WorkerPool{i} {{\n\
                 active_jobs: Vec<String>,\n\
                 stopped_count: usize,\n\
                 called_times: u64,\n\
             }}\n\
             \n\
             impl WorkerPool{i} {{\n\
                 pub fn new_worker_pool_{i}(initialCapacity: usize) -> Self {{\n\
                     Self {{ active_jobs: Vec::with_capacity(initialCapacity), stopped_count: 0, called_times: 0 }}\n\
                 }}\n\
             \n\
                 /// Landed changes are merging and settling policies without dropping items.\n\
                 pub fn processNextJob{i}(&mut self, payload_bytes: &[u8], unique_tag_{i}: &str) -> BTreeMap<String, usize> {{\n\
                     let mut counts = BTreeMap::new();\n\
                     for line in String::from_utf8_lossy(payload_bytes).lines() {{\n\
                         let trimmed = line.trim();\n\
                         if !trimmed.is_empty() && trimmed.contains(unique_tag_{i}) {{\n\
                             *counts.entry(trimmed.to_string()).or_insert(0) += 1;\n\
                         }}\n\
                     }}\n\
                     self.called_times += 1;\n\
                     self.stopped_count += counts.len();\n\
                     counts\n\
                 }}\n\
             \n\
                 pub fn verify_status_and_classes_{i}(&self) -> bool {{\n\
                     self.called_times >= self.stopped_count as u64 && self.active_jobs.len() < 1024\n\
                 }}\n\
             }}\n"
        )
    }

    fn realistic_ts_source(i: usize) -> String {
        format!(
            "// Component {i}: renders XMLHttpRequest status and getURLForID helpers.\n\
             export interface SessionSnapshot{i} {{\n\
               readonly workspaceId: string;\n\
               readonly pendingChanges: ReadonlyArray<string>;\n\
               readonly updatedAtMillis: number;\n\
             }}\n\
             \n\
             export function computeDiffSummary{i}(snapshot: SessionSnapshot{i}, marker_{i}: string): string {{\n\
               const filteredItems = snapshot.pendingChanges.filter((item) => item.includes(marker_{i}));\n\
               const stoppingCondition = filteredItems.length === 0 ? 'idle' : 'running';\n\
               return `${{snapshot.workspaceId}}:${{stoppingCondition}}:${{filteredItems.join(',')}}`;\n\
             }}\n\
             \n\
             export class IndexQueryPlanner{i} {{\n\
               private cachedPolicies = new Map<string, number>();\n\
               public registerPolicy{i}(policyName: string, weightValue: number): void {{\n\
                 this.cachedPolicies.set(policyName.toLowerCase(), weightValue);\n\
               }}\n\
               public lookupPolicy{i}(policyName: string): number {{\n\
                 return this.cachedPolicies.get(policyName.toLowerCase()) ?? 0;\n\
               }}\n\
             }}\n"
        )
    }

    fn build_3000_file_project(dir: &Path) -> Arc<Project> {
        let project = Project::open("bench_index", &dir.join("bench.db")).unwrap();
        let mut files: Vec<(String, Option<(FileKind, Vec<u8>)>)> = Vec::with_capacity(3000);
        for i in 0..3000usize {
            let (path, content) = if i.is_multiple_of(2) {
                (format!("crates/mod_{:02}/src/worker_{:04}.rs", i % 30, i), realistic_rust_source(i))
            } else {
                (format!("web/pkg_{:02}/src/component_{:04}.ts", i % 30, i), realistic_ts_source(i))
            };
            files.push((path, Some((FileKind::File, content.into_bytes()))));
        }
        let borrowed: Vec<(&str, Option<(FileKind, Vec<u8>)>)> = files.iter().map(|(p, e)| (p.as_str(), e.clone())).collect();
        commit_files(&project, &borrowed);
        project
    }

    fn apply_index_prod_sync(index: &Index) {
        // Applies the production durability pragmas of the index's `Db` (`NORMAL; checkpoint_fullfsync = 0`).
        index.db.read().apply_prod_sync().unwrap();
    }

    #[test]
    fn file_words_matches_reference_across_edge_cases_and_unicode() {
        let tricky_code = concat!(
            "pub fn changedForYou_nextJob(HTTPServer2: usize, XMLHttpRequest: &str) {\n",
            "    let a = \"stopped stopping called calling passed passing buzzing running pinned planned\";\n",
            "    let b = \"aies abies abcies dings abings abcings aied abced abing abbing\";\n",
            "    let c = \"status this class is policy policies land lands landing landed merge merges merged merging\";\n",
            "    let d = \"_leading trailing_ __double__ ___ 5.6 v2Beta3 1A2B aBCd ABCd getURLForID\";\n",
            "    let u = \"überStraße ÄÖÜä ΟΣ ΟΣΑ İ ²Foo кириллица 日本語 — emoji🚀split\";\n",
            "    let long_seg = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\";\n",
            "    let ok_seg = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\";\n",
            "    let long_name = \"a_b_c_d_e_f_g_h_i_j_k_l_m_n_o_p_q_r_s_t_u_v_w_x_y_z_0_1_2_3_4_5_6_7_8_9_a_b_c_d_e_f_g_h_i_j_k_l_m_n_o_p_q_r_s_t_u_v_w_x_y_z_0_1_2_3_4_5_6_7_8_9_a_b_c_d_e_f_g_h_i_j_k_l_m_n_o_p_q_r_s_t_u_v_w_x_y_z_0_1_2_3_4_5_6_7_8_9\";\n",
            "}\n",
        );
        let cases: &[(&str, &[u8])] = &[
            ("src/camelCase/mod_name.rs", tricky_code.as_bytes()),
            ("src/empty.rs", b""),
            ("assets/image.bin", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR binary data"),
            ("src/bad_utf8.rs", b"fn valid_name() {}\xff\xfe\xfd trailingWord"),
            ("docs/İ-ΟΣ/über.md", "ΟΣ İ überStraße".as_bytes()),
            ("no_ext", b"plain_word"),
        ];
        for (path, bytes) in cases {
            assert_eq!(file_words(path, bytes), ref_file_words(path, bytes), "mismatch for {path}");
        }

        // > MOST_WORDS (25,000 distinct words) must keep the exact lexicographical first 20,000.
        let mut many = String::with_capacity(25_000 * 12);
        for i in (0..25_000).rev() {
            many.push_str(&format!("w{:05} ", i));
        }
        assert_eq!(words::distinct_joined(&many, MOST_WORDS), ref_distinct(ref_of(&many)));
        assert_eq!(file_words("src/many.txt", many.as_bytes()), ref_file_words("src/many.txt", many.as_bytes()));
        assert_eq!(words::distinct_joined(&many, MOST_WORDS).split(' ').count(), MOST_WORDS);
        let mut collected = BTreeSet::new();
        words::collect_into(&many, &mut collected);
        let collected_joined: String = collected.into_iter().take(MOST_WORDS).collect::<Vec<_>>().join(" ");
        assert_eq!(collected_joined, ref_distinct(ref_of(&many)));

        // Hostile inputs: 100k underscores and 200k-byte single identifier must stay linear and not panic.
        let hostile = format!("{} {} valid_token", "_".repeat(100_000), "x".repeat(200_000));
        assert_eq!(file_words("src/hostile.txt", hostile.as_bytes()), ref_file_words("src/hostile.txt", hostile.as_bytes()));
    }

    #[test]
    fn file_words_matches_reference_on_random_inputs() {
        let seed: u64 = 0x5eed_cafe_1234_5678;
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state
        };
        let alphabet: &[char] = &[
            'a', 'b', 'c', 'd', 'e', 'g', 'i', 'l', 'n', 'p', 's', 'u', 'y', 'z',
            'A', 'B', 'C', 'D', 'S', 'Z', '0', '1', '2', '9', '_', ' ', '\n', '.', ':', '-', '/',
            'ü', 'Ü', 'ß', 'ä', 'Ä', 'Σ', 'Ο', 'İ', '²', '—',
        ];
        for case in 0..200 {
            let len = (next() % 400) as usize;
            let mut text = String::with_capacity(len * 2);
            for _ in 0..len {
                let c = alphabet[(next() as usize) % alphabet.len()];
                text.push(c);
            }
            let path = format!("dir_{}/SubDir_{}/File_{}.rs", case % 5, case % 7, case);
            assert_eq!(
                file_words(&path, text.as_bytes()),
                ref_file_words(&path, text.as_bytes()),
                "seed={seed:#x} case={case} text={text:?}"
            );
            assert_eq!(
                words::distinct_joined(&text, MOST_WORDS),
                ref_distinct(ref_of(&text)),
                "seed={seed:#x} case={case} text={text:?}"
            );
            let mut set = BTreeSet::new();
            words::collect_into(&text, &mut set);
            let via_set = set.into_iter().take(MOST_WORDS).collect::<Vec<_>>().join(" ");
            assert_eq!(via_set, ref_distinct(ref_of(&text)), "collect_into seed={seed:#x} case={case} text={text:?}");
        }
    }

    #[test]
    fn index_matches_reference_terms_for_text_binary_sealed_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let rs_code = realistic_rust_source(7).into_bytes();
        let ts_code = realistic_ts_source(11).into_bytes();
        let binary = b"\x00\x01\x02binary_secret_never_indexed".to_vec();
        let sealed = b"API_KEY=sealed:k1:deadbeef\nPUBLIC_NAME=visible".to_vec();
        let huge = vec![b'a'; MAX_TEXT + 1024];

        let head = commit_files(
            &project,
            &[
                ("src/mod_a/worker_07.rs", Some((FileKind::File, rs_code.clone()))),
                ("web/comp_11.ts", Some((FileKind::File, ts_code.clone()))),
                ("assets/blob.bin", Some((FileKind::File, binary))),
                (".env", Some((FileKind::Sealed, sealed))),
                ("data/empty.txt", Some((FileKind::File, vec![]))),
                ("data/huge.txt", Some((FileKind::File, huge))),
            ],
        );
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), head);

        // Verify FTS5 vocabulary matches exact reference expectations for every file.
        let got = indexed_terms_for_kind(&project.index, Kind::File);
        for (path, bytes) in [
            ("src/mod_a/worker_07.rs", rs_code.as_slice()),
            ("web/comp_11.ts", ts_code.as_slice()),
            ("assets/blob.bin", b"\x00\x01\x02binary_secret_never_indexed".as_slice()),
            ("data/empty.txt", b"".as_slice()),
            ("data/huge.txt", b"".as_slice()),
        ] {
            let id = path_id(&project, path);
            let expected_str = ref_file_words(path, bytes);
            let mut expected: Vec<String> = expected_str.split(' ').filter(|s| !s.is_empty()).map(str::to_owned).collect();
            expected.sort();
            expected.dedup();
            assert_eq!(got.get(&id).cloned().unwrap_or_default(), expected, "FTS terms mismatch for {path}");
        }
        // Sealed file has its shown() content indexed (values masked as "sealed"), never the raw ciphertext hex.
        assert!(project.index.find(Kind::File, &[words::wanted("deadbeef")], 10).unwrap().is_empty());
        assert!(!project.index.find(Kind::File, &[words::path_part(".env")], 10).unwrap().is_empty());
        // Binary file content is never indexed, only its path.
        assert!(project.index.find(Kind::File, &[words::wanted("binary_secret_never_indexed")], 10).unwrap().is_empty());
        assert!(!project.index.find(Kind::File, &[words::path("assets/blob.bin")], 10).unwrap().is_empty());
    }

    #[test]
    fn sliced_catch_up_and_head_changes_and_renew_stay_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        // 12 files of 2.5 MiB each (~30 MiB > PORTION=16 MiB) guarantees >= 2 batches even with BATCH=1000,
        // while `.txt` whitespace padding keeps debug-mode indexing well under 1s.
        let pad = " ".repeat(2_500_000);
        let mut initial: Vec<(String, Option<(FileKind, Vec<u8>)>)> = Vec::with_capacity(12);
        for i in 0..12 {
            let body = format!("token_v1_{i:02} fn_initial_{i:02}\n{pad}");
            initial.push((format!("src/f_{i:02}.txt"), Some((FileKind::File, body.into_bytes()))));
        }
        let borrowed: Vec<(&str, Option<(FileKind, Vec<u8>)>)> = initial.iter().map(|(p, e)| (p.as_str(), e.clone())).collect();
        let t1 = commit_files(&project, &borrowed);

        // Advance partially through T1 (stop as soon as done is non-empty while tree != t1).
        let mut slice = Duration::from_micros(500);
        loop {
            project.index.catch_up(&project, slice).unwrap();
            let st = project.index.state().unwrap();
            if st.tree == t1 || !st.done.is_empty() {
                break;
            }
            slice = (slice * 2).min(Duration::from_secs(2));
        }

        // Land T2 mid-catch-up: edit an early file (f_00), delete a mid file (f_06), add a new file (f_12).
        let t2 = commit_files(
            &project,
            &[
                ("src/f_00.txt", Some((FileKind::File, b"pub fn fn_updated_00() { /* token_v2_00 */ }\n".to_vec()))),
                ("src/f_06.txt", None),
                ("src/f_12.txt", Some((FileKind::File, b"pub fn fn_added_12() { /* token_v2_12 */ }\n".to_vec()))),
            ],
        );

        let calls = catch_up_sliced(&project, Duration::from_millis(2));
        assert!(calls >= 1);
        assert_eq!(project.index.tree().unwrap(), t2);

        // Verify all T2 edits/deletions/additions are accurately indexed.
        assert!(project.index.find(Kind::File, &["token_v1_00".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::File, &["token_v2_00".into()], 10).unwrap(), vec![path_id(&project, "src/f_00.txt")]);
        assert!(project.index.find(Kind::File, &["token_v1_06".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::File, &["token_v2_12".into()], 10).unwrap(), vec![path_id(&project, "src/f_12.txt")]);
        assert_eq!(project.index.find(Kind::File, &["token_v1_11".into()], 10).unwrap(), vec![path_id(&project, "src/f_11.txt")]);

        // Compare final vocabulary against a single-shot rebuild via renew().
        let after_sliced = indexed_terms_for_kind(&project.index, Kind::File);
        assert!(project.index.pending.lock().is_none(), "pending diff must be cleared once caught up");
        project.index.renew().unwrap();
        assert_eq!(project.index.tree().unwrap(), *EMPTY_TREE);
        assert!(project.index.pending.lock().is_none());
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), t2);
        let after_renew = indexed_terms_for_kind(&project.index, Kind::File);
        assert_eq!(after_sliced, after_renew);
    }

    #[test]
    fn pending_diff_cache_is_reused_across_slices_and_cleared_on_renew() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        // 12 files of 2.5 MiB each (~30 MiB > PORTION=16 MiB) forces at least 2 batches.
        let pad = " ".repeat(2_500_000);
        let files: Vec<(String, Option<(FileKind, Vec<u8>)>)> = (0..12)
            .map(|i| (format!("src/chunk_{i:02}.txt"), Some((FileKind::File, format!("marker_{i:02}\n{pad}").into_bytes()))))
            .collect();
        let borrowed: Vec<(&str, Option<(FileKind, Vec<u8>)>)> = files.iter().map(|(p, e)| (p.as_str(), e.clone())).collect();
        let head = commit_files(&project, &borrowed);

        project.index.diff_calls.store(0, Ordering::Relaxed);
        // Pause mid-diff (first call processes batch 1 of 6 files, then times out before batch 2).
        let mut slice = Duration::from_micros(500);
        loop {
            project.index.catch_up(&project, slice).unwrap();
            let st = project.index.state().unwrap();
            if st.tree == head {
                break;
            }
            if !st.done.is_empty() {
                assert!(project.index.pending.lock().is_some(), "paused catch_up must cache pending diff");
                assert_eq!(project.index.diff_calls.load(Ordering::Relaxed), 1);
                break;
            }
            slice = (slice * 2).min(Duration::from_secs(2));
        }

        // Resuming reuses the cached diff without calling diff_trees again.
        catch_up_sliced(&project, Duration::from_millis(2));
        assert_eq!(project.index.tree().unwrap(), head);
        assert_eq!(project.index.diff_calls.load(Ordering::Relaxed), 1);
        assert!(project.index.pending.lock().is_none(), "pending diff must be dropped on completion");

        // Starting a partial rebuild and calling renew() must clear pending immediately.
        project.index.renew().unwrap();
        project.index.catch_up(&project, Duration::ZERO).unwrap();
        assert!(project.index.pending.lock().is_some());
        project.index.renew().unwrap();
        assert!(project.index.pending.lock().is_none(), "renew() must invalidate pending diff");
    }

    #[test]
    fn deletions_edits_readditions_and_empty_tree_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        // C2: add a, b, c.
        let t2 = commit_files(
            &project,
            &[
                ("src/a.rs", Some((FileKind::File, b"fn alpha_old() {}".to_vec()))),
                ("src/b.rs", Some((FileKind::File, b"fn beta_first() {}".to_vec()))),
                ("src/c.rs", Some((FileKind::File, b"fn gamma_stays() {}".to_vec()))),
            ],
        );
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), t2);
        assert_eq!(project.index.find(Kind::File, &["alpha_old".into()], 10).unwrap(), vec![path_id(&project, "src/a.rs")]);
        assert_eq!(project.index.find(Kind::File, &["beta_first".into()], 10).unwrap(), vec![path_id(&project, "src/b.rs")]);

        // C3: edit a, delete b, add d.
        let t3 = commit_files(
            &project,
            &[
                ("src/a.rs", Some((FileKind::File, b"fn alpha_new() {}".to_vec()))),
                ("src/b.rs", None),
                ("src/d.rs", Some((FileKind::File, b"fn delta_added() {}".to_vec()))),
            ],
        );
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), t3);
        assert!(project.index.find(Kind::File, &["alpha_old".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::File, &["alpha_new".into()], 10).unwrap(), vec![path_id(&project, "src/a.rs")]);
        assert!(project.index.find(Kind::File, &["beta_first".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::File, &["gamma_stays".into()], 10).unwrap(), vec![path_id(&project, "src/c.rs")]);
        assert_eq!(project.index.find(Kind::File, &["delta_added".into()], 10).unwrap(), vec![path_id(&project, "src/d.rs")]);

        // C4: re-add b with new contents.
        let t4 = commit_files(&project, &[("src/b.rs", Some((FileKind::File, b"fn beta_reborn() {}".to_vec())))]);
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), t4);
        assert!(project.index.find(Kind::File, &["beta_first".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::File, &["beta_reborn".into()], 10).unwrap(), vec![path_id(&project, "src/b.rs")]);

        // C5: delete everything back to EMPTY_TREE.
        let t5 = commit_files(&project, &[("src/a.rs", None), ("src/b.rs", None), ("src/c.rs", None), ("src/d.rs", None)]);
        assert_eq!(t5, *EMPTY_TREE);
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), *EMPTY_TREE);
        assert!(project.index.find(Kind::File, &["alpha_new".into()], 10).unwrap().is_empty());
        assert!(project.index.find(Kind::File, &["beta_reborn".into()], 10).unwrap().is_empty());

        // C6: re-add a after EMPTY_TREE.
        let t6 = commit_files(&project, &[("src/a.rs", Some((FileKind::File, b"fn alpha_after_empty() {}".to_vec())))]);
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.tree().unwrap(), t6);
        assert_eq!(project.index.find(Kind::File, &["alpha_after_empty".into()], 10).unwrap(), vec![path_id(&project, "src/a.rs")]);
    }

    #[test]
    fn texts_indexes_changes_messages_and_updated_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .write(|tx| {
                tx.run(
                    "INSERT INTO messages (sender, target, text, state, at) VALUES ('ann', 'all', 'Investigate zebra_message_token', 'said', 100)",
                    (),
                )?;
                tx.run(
                    "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('old_task_title', 'spec body', 0, 'open', 'ann', '', 100, 100)",
                    (),
                )?;
                let tree = tx.head()?.tree;
                tx.add_change(Change { summary: "quokka_change_token".into(), ..Change::new(ChangeKind::Land, tree) })?;
                Ok(())
            })
            .unwrap();

        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert_eq!(project.index.find(Kind::Message, &["zebra_message_token".into()], 10).unwrap().len(), 1);
        assert_eq!(project.index.find(Kind::Change, &["quokka_change_token".into()], 10).unwrap().len(), 1);
        assert_eq!(project.index.find(Kind::Task, &["old_task_title".into()], 10).unwrap().len(), 1);

        // Updating a task replaces its previous indexed terms.
        project
            .write(|tx| {
                tx.run("UPDATE tasks SET title = 'new_task_title', updated = 200 WHERE id = 1", ())?;
                Ok(())
            })
            .unwrap();
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();
        assert!(project.index.find(Kind::Task, &["old_task_title".into()], 10).unwrap().is_empty());
        assert_eq!(project.index.find(Kind::Task, &["new_task_title".into()], 10).unwrap(), vec![1]);
    }

    /// Reference pre-optimization `Index::files` (BATCH=100, uncached `diff_trees`, duplicate
    /// `size()`, unconditional `DELETE`, `ref_file_words`) for apples-to-apples benchmark runs.
    fn ref_catch_up_sliced(index: &Index, project: &Project, initial_slice: Duration) -> (usize, usize) {
        let head = project.read(|view| view.head()).unwrap().tree;
        let mut calls = 0usize;
        let mut diffs = 0usize;
        let mut slice = initial_slice;
        while index.tree().unwrap() != head {
            let before = index.state().unwrap();
            let end = Instant::now() + slice;
            let mut state = before.clone();
            loop {
                if state.tree == state.to {
                    if state.to == head {
                        break;
                    }
                    (state.to, state.done) = (head, String::new());
                }
                diffs += 1;
                let deltas = project.read(|view| diff_trees(view, state.tree, state.to)).unwrap();
                let mut left = &deltas[deltas.partition_point(|d| d.path <= state.done)..];
                let mut timed_out = false;
                while !left.is_empty() {
                    if Instant::now() > end {
                        timed_out = true;
                        break;
                    }
                    let texts = project
                        .read(|view| {
                            let size = |d: &Delta| Ok::<_, Error>(d.after.map(|file| view.size(file.hash)).transpose()?.filter(|size| *size <= MAX_TEXT as u64));
                            let mut texts = vec![];
                            for d in knujia_core::objects::portion(&left[..left.len().min(100)], |d| Ok(size(d)?.unwrap_or(0)))? {
                                let id: Option<i64> = view.value("SELECT id FROM paths WHERE path = ?1", (&d.path,))?;
                                let text = d.after.map(|file| if size(d)?.is_some() { shown(view, file) } else { Ok(Arc::default()) }).transpose()?;
                                texts.push((id, &*d.path, text));
                            }
                            Ok(texts)
                        })
                        .unwrap();
                    state.done = left[texts.len() - 1].path.clone();
                    left = &left[texts.len()..];
                    let rows: Vec<_> = texts
                        .into_par_iter()
                        .filter_map(|(id, path, text)| Some((row(Kind::File, id?), true, text.map(|text| ref_file_words(path, &text)).unwrap_or_default())))
                        .collect();
                    index.write(&rows, &state).unwrap();
                }
                if timed_out {
                    break;
                }
                state.tree = state.to;
                index.write(&[], &state).unwrap();
            }
            calls += 1;
            let after = index.state().unwrap();
            if after.tree == before.tree && after.to == before.to && after.done == before.done {
                slice = (slice * 2).max(Duration::from_millis(1)).min(Duration::from_secs(5));
            } else {
                slice = initial_slice;
            }
        }
        (calls, diffs)
    }

    /// Reproducible `--release` benchmark for sliced `Index::catch_up` over 3,000 realistic files.
    /// Run: `cargo test -p knujia-hub --release --lib show::index::tests::bench_index_catch_up_3000_files_sliced -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_index_catch_up_3000_files_sliced() {
        let dir = tempfile::tempdir().unwrap();
        let project = build_3000_file_project(dir.path());
        let head = project.read(|view| view.head()).unwrap().tree;

        let mut ref_samples = Vec::with_capacity(5);
        let mut opt_samples = Vec::with_capacity(5);
        let (mut ref_calls, mut ref_diffs) = (0, 0);
        let (mut opt_calls, mut opt_diffs) = (0, 0);
        for _ in 0..5 {
            project.index.renew().unwrap();
            project.cache.clear();
            let start = Instant::now();
            (ref_calls, ref_diffs) = ref_catch_up_sliced(&project.index, &project, Duration::from_millis(5));
            ref_samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(project.index.tree().unwrap(), head);

            project.index.renew().unwrap();
            project.cache.clear();
            project.index.diff_calls.store(0, Ordering::Relaxed);
            let start = Instant::now();
            opt_calls = catch_up_sliced(&project, Duration::from_millis(5));
            opt_samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(project.index.tree().unwrap(), head);
            assert_eq!(project.index.find(Kind::File, &["unique_tag_2998".into()], 10).unwrap().len(), 1);
            opt_diffs = project.index.diff_calls.load(Ordering::Relaxed);
        }
        ref_samples.sort_by(f64::total_cmp);
        opt_samples.sort_by(f64::total_cmp);
        println!(
            "bench_index_catch_up_3000_files_sliced (5ms slices, test sync): ref_median={:.2}ms (calls={} diffs={}) opt_median={:.2}ms (calls={} diffs={}) speedup={:.2}x opt_samples={:?}",
            ref_samples[2],
            ref_calls,
            ref_diffs,
            opt_samples[2],
            opt_calls,
            opt_diffs,
            ref_samples[2] / opt_samples[2],
            opt_samples.iter().map(|v| format!("{v:.2}ms")).collect::<Vec<_>>(),
        );
    }

    /// Same 3,000-file sliced `Index::catch_up` benchmark with real production SQLite durability
    /// (`FULL + checkpoint_fullfsync = 1` on baseline `Db::open` vs `NORMAL + checkpoint_fullfsync = 0` on `Db::open_derived`).
    /// Run: `cargo test -p knujia-hub --release --lib show::index::tests::bench_index_catch_up_3000_files_prod_durability -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_index_catch_up_3000_files_prod_durability() {
        let dir = tempfile::tempdir().unwrap();
        let project = build_3000_file_project(dir.path());
        let head = project.read(|view| view.head()).unwrap().tree;

        let mut ref_samples = Vec::with_capacity(5);
        let mut opt_samples = Vec::with_capacity(5);
        let (mut ref_calls, mut ref_diffs) = (0, 0);
        let (mut opt_calls, mut opt_diffs) = (0, 0);
        for _ in 0..5 {
            project.index.renew().unwrap();
            project.index.db.read().apply_sync("PRAGMA synchronous = FULL; PRAGMA checkpoint_fullfsync = 1;").unwrap();
            project.cache.clear();
            let start = Instant::now();
            (ref_calls, ref_diffs) = ref_catch_up_sliced(&project.index, &project, Duration::from_millis(5));
            ref_samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(project.index.tree().unwrap(), head);

            project.index.renew().unwrap();
            apply_index_prod_sync(&project.index);
            project.cache.clear();
            project.index.diff_calls.store(0, Ordering::Relaxed);
            let start = Instant::now();
            opt_calls = catch_up_sliced(&project, Duration::from_millis(5));
            opt_samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(project.index.tree().unwrap(), head);
            assert_eq!(project.index.find(Kind::File, &["unique_tag_2998".into()], 10).unwrap().len(), 1);
            opt_diffs = project.index.diff_calls.load(Ordering::Relaxed);
        }
        ref_samples.sort_by(f64::total_cmp);
        opt_samples.sort_by(f64::total_cmp);
        println!(
            "bench_index_catch_up_3000_files_prod_durability (5ms slices, prod sync): ref_median={:.2}ms (calls={} diffs={}) opt_median={:.2}ms (calls={} diffs={}) speedup={:.2}x opt_samples={:?}",
            ref_samples[2],
            ref_calls,
            ref_diffs,
            opt_samples[2],
            opt_calls,
            opt_diffs,
            ref_samples[2] / opt_samples[2],
            opt_samples.iter().map(|v| format!("{v:.2}ms")).collect::<Vec<_>>(),
        );
    }

    /// Reproducible `--release` benchmark for tokenizing + deduplicating 2 MB of source code.
    /// Run: `cargo test -p knujia-hub --release --lib show::index::tests::bench_words_tokenize_2mb -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_words_tokenize_2mb() {
        let mut text = String::with_capacity(2_200_000);
        let mut i = 0usize;
        while text.len() < 2_000_000 {
            if i.is_multiple_of(2) {
                text.push_str(&realistic_rust_source(i));
            } else {
                text.push_str(&realistic_ts_source(i));
            }
            i += 1;
        }
        let mut ref_samples = Vec::with_capacity(5);
        let mut opt_samples = Vec::with_capacity(5);
        let mut expected = String::new();
        for _ in 0..5 {
            let start = Instant::now();
            let got_ref = ref_distinct(ref_of(&text));
            ref_samples.push(start.elapsed().as_secs_f64() * 1000.0);

            let start = Instant::now();
            let got_opt = words::distinct_joined(&text, MOST_WORDS);
            opt_samples.push(start.elapsed().as_secs_f64() * 1000.0);

            assert_eq!(got_opt, got_ref);
            expected = got_ref;
        }
        ref_samples.sort_by(f64::total_cmp);
        opt_samples.sort_by(f64::total_cmp);
        println!(
            "bench_words_tokenize_2mb ({} bytes, {} output bytes): ref_median={:.2}ms opt_median={:.2}ms speedup={:.2}x opt_samples={:?}",
            text.len(),
            expected.len(),
            ref_samples[2],
            opt_samples[2],
            ref_samples[2] / opt_samples[2],
            opt_samples.iter().map(|v| format!("{v:.2}ms")).collect::<Vec<_>>()
        );
    }
}
