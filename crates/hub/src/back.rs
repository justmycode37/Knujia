//! A hub that has gone back in time: its computer has failed before its newest minute was kept elsewhere, or
//! somebody has put a copy in its place. The computers that it works with still know what had landed since. So
//! with every answer they get a receipt of each new change: all there is about it, under a seal that only this
//! hub can make. Without the seal, somebody could bring in what no check and no reviewer has seen.

use crate::landing::{self, Words};
use crate::hub::Answer;
use crate::open::Memory;
use crate::people::Place;
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::forget::{self, Gone};
use crate::{merging, reviews, tasks, taken, talk, work};
use knujia_core::ids::*;
use knujia_core::merge::renames;
use knujia_core::objects::{Draft, Edits, Source, diff_trees};
use knujia_core::reply::short;
use knujia_core::time::Millis;
use knujia_core::wire::{Blobs, Desk, On, pack, unpack};
use knujia_core::{Error, Hash, Result, err, fail};
use parking_lot::Mutex;
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Weak};

/// What travels with one answer, and how many changes. Of a larger one the largest contents stay here, and whoever
/// brings it back finds them in their directories.
const SENT_ALONG: u64 = 8 << 20;
const MOST: i64 = 50;
/// A computer that has no receipt yet gets those of the last hour: a hub on the internet goes back by minutes.
const HOUR: i64 = 3_600_000;

#[derive(Serialize, Deserialize)]
struct Receipt {
    /// Which project it is, by the hash of its first change, as a hub can have many.
    project: Hash,
    on: On,
    /// The change before it.
    before: On,
    /// What the tables say about it. The first is the change itself.
    rows: Vec<(String, Map<String, Value>)>,
    edits: Edits,
    /// The change that it takes back.
    #[serde(default)]
    undoes: Option<On>,
}

/// What was taken out of the project for good. That has to come back before anything else, and it doesn't wait for a change
/// to travel with.
#[derive(Serialize, Deserialize)]
struct Note {
    project: Hash,
    gone: Vec<Gone>,
}

/// Maximum number of hub directories kept in the stat-validated seal key cache.
const KEY_CACHE_CAP: usize = 64;
/// Maximum number of project schema SQL entries kept in memory.
const ROW_SQL_CACHE_CAP: usize = 64;
/// Maximum number of sealed full receipts kept in memory.
const RECEIPT_CACHE_CAP: usize = 64;
/// Maximum total sealed bytes held across all cached receipts.
const RECEIPT_CACHE_MAX_BYTES: usize = 16 << 20;
/// Single receipts larger than this bypass the cache so one huge commit doesn't evict everything.
const RECEIPT_CACHE_MAX_ENTRY_BYTES: usize = 4 << 20;

const RECEIPT_TABLES: [&str; 4] = ["changes", "submissions", "workspaces", "tasks"];

#[derive(Clone, Copy, PartialEq, Eq)]
struct SealStamp {
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    len: u64,
}

impl SealStamp {
    fn of(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            len: meta.len(),
        }
    }
}

struct SealEntry {
    stamp: SealStamp,
    key: [u8; 32],
    tick: u64,
}

#[derive(Default)]
struct KeyCache {
    tick: u64,
    entries: HashMap<PathBuf, SealEntry>,
}

static KEY_CACHE: LazyLock<Mutex<KeyCache>> = LazyLock::new(|| Mutex::new(KeyCache::default()));

fn key_cache_get(dir: &Path, stamp: SealStamp) -> Option<[u8; 32]> {
    let mut cache = KEY_CACHE.lock();
    let tick = cache.tick.wrapping_add(1);
    let entry = cache.entries.get_mut(dir)?;
    if entry.stamp != stamp {
        return None;
    }
    entry.tick = tick;
    let key = entry.key;
    cache.tick = tick;
    Some(key)
}

fn key_cache_put(dir: &Path, stamp: SealStamp, key: [u8; 32]) {
    let mut cache = KEY_CACHE.lock();
    if !cache.entries.contains_key(dir)
        && cache.entries.len() >= KEY_CACHE_CAP
        && let Some(oldest) = cache.entries.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone())
    {
        cache.entries.remove(&oldest);
    }
    cache.tick = cache.tick.wrapping_add(1);
    let tick = cache.tick;
    if let Some(entry) = cache.entries.get_mut(dir) {
        *entry = SealEntry { stamp, key, tick };
    } else {
        cache.entries.insert(dir.to_path_buf(), SealEntry { stamp, key, tick });
    }
}

fn key_cache_remove(dir: &Path) {
    KEY_CACHE.lock().entries.remove(dir);
}

/// Reads an existing 32-byte seal file from a single open descriptor so the cached stat fingerprint
/// always matches the exact bytes read.
fn read_seal_file(file: &Path) -> Option<(Option<SealStamp>, [u8; 32])> {
    let mut f = std::fs::File::open(file).ok()?;
    let meta = f.metadata().ok()?;
    if meta.len() != 32 {
        return None;
    }
    let before = SealStamp::of(&meta);
    let mut buf = Vec::with_capacity(33);
    (&mut f).take(33).read_to_end(&mut buf).ok()?;
    let key: [u8; 32] = buf.try_into().ok()?;
    let stamp = f.metadata().ok().map(|m| SealStamp::of(&m)).filter(|after| *after == before);
    Some((stamp, key))
}

/// Lies next to the data of the projects and is made once, so it goes back with them and stays the same.
pub fn key(dir: &Path) -> Result<[u8; 32]> {
    let file = dir.join("seal");
    if let Ok(meta) = std::fs::metadata(&file)
        && meta.len() == 32
        && let Some(key) = key_cache_get(dir, SealStamp::of(&meta))
    {
        return Ok(key);
    }
    static MAKING: Mutex<()> = Mutex::new(());
    let _one = MAKING.lock();
    if let Some((stamp, key)) = read_seal_file(&file) {
        match stamp {
            Some(stamp) => key_cache_put(dir, stamp, key),
            None => key_cache_remove(dir),
        }
        return Ok(key);
    }
    key_cache_remove(dir);
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
    let new = file.with_extension("new");
    let mut out = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
    out.write_all(&key)?;
    out.sync_all()?;
    std::fs::rename(&new, &file)?;
    if let Ok(meta) = std::fs::metadata(&file)
        && meta.len() == 32
    {
        key_cache_put(dir, SealStamp::of(&meta), key);
    }
    Ok(key)
}

/// The contents are hashed on their own, so nobody can add something to the end of what is sealed.
fn seal(key: &[u8; 32], receipt: &[u8]) -> Hash {
    Hash::of_parts(&[key, &Hash::of(receipt).0])
}

pub fn is_on_trunk(view: &View, (id, hash): On) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM changes WHERE id = ?1 AND hash = ?2", (id, hash))?.is_some())
}

/// Whether this hub knows what became of a change. If not, there are receipts to ask for.
pub fn is_known(view: &View, on: On) -> Result<bool> {
    Ok(is_on_trunk(view, on)? || lost(view, on)?.is_some())
}

/// A change that couldn't come back in its old place: the newest one before it that is on trunk, and its edits
/// and those between the two, as they are handed in again.
fn lost(view: &View, (_, hash): On) -> Result<Option<(ChangeId, Vec<i64>)>> {
    Ok(view.row("SELECT base, taken FROM lost WHERE hash = ?1", (hash,))?.map(|(base, Json(taken))| (base, taken)))
}

/// What a directory stands on that was at these changes, the newest first: a change on trunk, and edits that
/// others bring there.
pub fn stands_on(view: &View, on: &[On]) -> Result<Option<(Change, Vec<i64>)>> {
    for on in on.iter().take(MOST as usize) {
        if is_on_trunk(view, *on)? {
            return Ok(Some((view.get_change(on.0)?, vec![])));
        }
        if let Some((base, taken)) = lost(view, *on)? {
            return Ok(Some((view.get_change(base)?, taken)));
        }
    }
    Ok(None)
}

/// A change with edits on top of it that others bring.
pub fn tree_with(view: &View, on: &Change, taken: &[i64]) -> Result<Hash> {
    let last = taken.last().map(|last| view.value("SELECT tree FROM taken WHERE id = ?1", (last,))).transpose()?;
    Ok(last.flatten().unwrap_or(on.tree))
}

/// The newest of these that is on trunk, together with its snapshot tree.
fn newest_with_tree(view: &View, of: &[On]) -> Result<Option<(On, Hash)>> {
    let trunk_tree = |on: On| view.value::<Hash>("SELECT tree FROM changes WHERE id = ?1 AND hash = ?2", (on.0, on.1));
    match of {
        [] => return Ok(None),
        [one] => return Ok(trunk_tree(*one)?.map(|tree| (*one, tree))),
        _ => {}
    }
    if of.windows(2).all(|pair| pair[0] >= pair[1]) {
        let mut prev: Option<On> = None;
        for &on in of {
            if prev == Some(on) {
                continue;
            }
            prev = Some(on);
            if let Some(tree) = trunk_tree(on)? {
                return Ok(Some((on, tree)));
            }
        }
        return Ok(None);
    }
    let mut sorted = of.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    sorted.dedup();
    for on in sorted {
        if let Some(tree) = trunk_tree(on)? {
            return Ok(Some((on, tree)));
        }
    }
    Ok(None)
}

/// The newest of these that is on trunk.
#[cfg(test)]
fn newest(view: &View, of: &[On]) -> Result<Option<On>> {
    Ok(newest_with_tree(view, of)?.map(|(on, _)| on))
}

struct RowSqlEntry {
    /// Pins the `Memory` allocation address until evicted or pruned, preventing ABA pointer reuse.
    guard: Weak<Memory>,
    sql: Arc<str>,
    tick: u64,
}

#[derive(Default)]
struct RowSqlCache {
    tick: u64,
    entries: HashMap<(usize, i64), RowSqlEntry>,
}

static ROW_SQL_CACHE: LazyLock<Mutex<RowSqlCache>> = LazyLock::new(|| Mutex::new(RowSqlCache::default()));

struct CachedReceipt {
    blobs_total_bytes: u64,
    sealed: Arc<[u8]>,
    sealed_hash: Option<Hash>,
    tick: u64,
}

#[derive(Default)]
struct ReceiptCache {
    tick: u64,
    total_bytes: usize,
    entries: HashMap<Hash, CachedReceipt>,
}

static RECEIPT_CACHE: LazyLock<Mutex<ReceiptCache>> = LazyLock::new(|| Mutex::new(ReceiptCache::default()));

fn receipt_cache_get(key: Hash, size: u64, room: u64, need_hash: bool) -> Option<(u64, Arc<[u8]>, Hash)> {
    let (blobs_total_bytes, sealed, cached_hash) = {
        let mut cache = RECEIPT_CACHE.lock();
        let tick = cache.tick.wrapping_add(1);
        let entry = cache.entries.get_mut(&key)?;
        if size.checked_add(entry.blobs_total_bytes).is_none_or(|next| next > room) {
            return None;
        }
        entry.tick = tick;
        let out = (entry.blobs_total_bytes, entry.sealed.clone(), entry.sealed_hash);
        cache.tick = tick;
        out
    };
    let hash = match (need_hash, cached_hash) {
        (_, Some(h)) => h,
        (false, None) => Hash([0; 32]),
        (true, None) => {
            let h = Hash::of(&sealed);
            if let Some(entry) = RECEIPT_CACHE.lock().entries.get_mut(&key) {
                entry.sealed_hash = Some(h);
            }
            h
        }
    };
    Some((blobs_total_bytes, sealed, hash))
}

fn receipt_cache_put(key: Hash, blobs_total_bytes: u64, sealed: Arc<[u8]>, sealed_hash: Option<Hash>) {
    let bytes = sealed.len();
    if bytes > RECEIPT_CACHE_MAX_ENTRY_BYTES {
        return;
    }
    let mut cache = RECEIPT_CACHE.lock();
    if let Some(old) = cache.entries.remove(&key) {
        cache.total_bytes = cache.total_bytes.saturating_sub(old.sealed.len());
    }
    while cache.entries.len() >= RECEIPT_CACHE_CAP || cache.total_bytes.saturating_add(bytes) > RECEIPT_CACHE_MAX_BYTES {
        let Some(oldest) = cache.entries.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| *k) else { break };
        if let Some(removed) = cache.entries.remove(&oldest) {
            cache.total_bytes = cache.total_bytes.saturating_sub(removed.sealed.len());
        }
    }
    cache.tick = cache.tick.wrapping_add(1);
    let tick = cache.tick;
    cache.total_bytes += bytes;
    cache.entries.insert(key, CachedReceipt { blobs_total_bytes, sealed, sealed_hash, tick });
}

fn table_json_expr(view: &View, table: &str, alias: &str) -> Result<String> {
    let all: Vec<String> = columns(view, table)?
        .into_iter()
        .map(|(name, is_blob)| {
            if is_blob {
                format!("'{name}', hex({alias}.\"{name}\")")
            } else {
                format!("'{name}', {alias}.\"{name}\"")
            }
        })
        .collect();
    Ok(format!("json_object({})", all.join(", ")))
}

/// Returns the cached 4-table `json_object` join SQL for this project's current SQLite schema version.
fn receipt_rows_sql(view: &View) -> Result<Arc<str>> {
    let schema_version: i64 = view.value("PRAGMA schema_version", ())?.unwrap_or(0);
    let key = (Arc::as_ptr(&view.project.memory) as usize, schema_version);
    {
        let mut cache = ROW_SQL_CACHE.lock();
        let tick = cache.tick.wrapping_add(1);
        if let Some(entry) = cache.entries.get_mut(&key) {
            entry.tick = tick;
            let sql = entry.sql.clone();
            cache.tick = tick;
            return Ok(sql);
        }
    }
    let c_json = table_json_expr(view, "changes", "c")?;
    let s_json = table_json_expr(view, "submissions", "s")?;
    let w_json = table_json_expr(view, "workspaces", "w")?;
    let t_json = table_json_expr(view, "tasks", "t")?;
    let sql: Arc<str> = format!(
        "SELECT c.id, s.id, s.undoes, {c_json}, \
         CASE WHEN s.id IS NOT NULL THEN {s_json} END, \
         CASE WHEN w.id IS NOT NULL THEN {w_json} END, \
         CASE WHEN t.id IS NOT NULL THEN {t_json} END \
         FROM changes c \
         LEFT JOIN submissions s ON s.id = c.submission \
         LEFT JOIN workspaces w ON w.id = s.workspace \
         LEFT JOIN tasks t ON t.id = c.task \
         WHERE c.id BETWEEN ?1 AND ?2 \
         ORDER BY c.id DESC"
    )
    .into();
    let mut cache = ROW_SQL_CACHE.lock();
    cache.entries.retain(|_, entry| entry.guard.strong_count() > 0);
    if !cache.entries.contains_key(&key)
        && cache.entries.len() >= ROW_SQL_CACHE_CAP
        && let Some(oldest) = cache.entries.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| *k)
    {
        cache.entries.remove(&oldest);
    }
    cache.tick = cache.tick.wrapping_add(1);
    let tick = cache.tick;
    cache.entries.insert(key, RowSqlEntry { guard: Arc::downgrade(&view.project.memory), sql: sql.clone(), tick });
    Ok(sql)
}

struct ChangeMeta {
    id: ChangeId,
    hash: Hash,
    tree: Hash,
    at: Millis,
    submission: Option<SubmissionId>,
}

impl TryFrom<&rusqlite::Row<'_>> for ChangeMeta {
    type Error = rusqlite::Error;
    fn try_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self { id: row.get(0)?, hash: row.get(1)?, tree: row.get(2)?, at: row.get(3)?, submission: row.get(4)? })
    }
}

struct JoinedRows {
    change_id: ChangeId,
    sub_id: Option<SubmissionId>,
    undoes: Option<ChangeId>,
    raw: [Option<String>; 4],
}

impl TryFrom<&rusqlite::Row<'_>> for JoinedRows {
    type Error = rusqlite::Error;
    fn try_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            change_id: row.get(0)?,
            sub_id: row.get(1)?,
            undoes: row.get(2)?,
            raw: [row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?],
        })
    }
}

struct ReceiptPlan {
    on: On,
    tree: Hash,
    before: On,
    before_tree: Hash,
    sub_id: SubmissionId,
}

struct ForgottenState {
    last: Millis,
    sig: Hash,
    hashes: HashSet<Hash>,
}

/// Reads the `forgotten` table once to get `last`, the exact set of forgotten hashes, and a content
/// fingerprint so any change (including same-timestamp forks or older replays) invalidates cached receipts.
fn forgotten_state(view: &View) -> Result<ForgottenState> {
    let rows: Vec<(Hash, String, String, Millis)> =
        view.rows("SELECT hash, path, by, at FROM forgotten ORDER BY hash, path", ())?;
    if rows.is_empty() {
        return Ok(ForgottenState { last: 0, sig: Hash([0; 32]), hashes: HashSet::new() });
    }
    let mut last = i64::MIN;
    let mut hashes = HashSet::with_capacity(rows.len());
    let mut sha = Context::new(&SHA256);
    sha.update(&(rows.len() as u64).to_le_bytes());
    for (hash, path, by, at) in &rows {
        last = last.max(*at);
        hashes.insert(*hash);
        sha.update(&hash.0);
        sha.update(&(path.len() as u64).to_le_bytes());
        sha.update(path.as_bytes());
        sha.update(&(by.len() as u64).to_le_bytes());
        sha.update(by.as_bytes());
        sha.update(&at.to_le_bytes());
    }
    let digest = sha.finish();
    let mut sig = [0u8; 32];
    sig.copy_from_slice(digest.as_ref());
    Ok(ForgottenState { last, sig: Hash(sig), hashes })
}

#[allow(clippy::too_many_arguments)]
fn receipt_cache_key(
    seal_key: &[u8; 32],
    project_hash: Hash,
    on: On,
    tree: Hash,
    before: On,
    before_tree: Hash,
    forgotten_sig: Hash,
    undoes: Option<On>,
    raw_rows: &[Option<String>; 4],
) -> Hash {
    let mut sha = Context::new(&SHA256);
    sha.update(seal_key);
    sha.update(&project_hash.0);
    sha.update(&on.0.0.to_le_bytes());
    sha.update(&on.1.0);
    sha.update(&tree.0);
    sha.update(&before.0.0.to_le_bytes());
    sha.update(&before.1.0);
    sha.update(&before_tree.0);
    sha.update(&forgotten_sig.0);
    match undoes {
        None => sha.update(&[0]),
        Some((uid, uhash)) => {
            sha.update(&[1]);
            sha.update(&uid.0.to_le_bytes());
            sha.update(&uhash.0);
        }
    }
    for slot in raw_rows {
        match slot {
            None => sha.update(&[0]),
            Some(s) => {
                sha.update(&[1]);
                sha.update(&(s.len() as u64).to_le_bytes());
                sha.update(s.as_bytes());
            }
        }
    }
    let digest = sha.finish();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    Hash(out)
}

#[cfg(test)]
fn clear_caches() {
    KEY_CACHE.lock().entries.clear();
    ROW_SQL_CACHE.lock().entries.clear();
    let mut receipts = RECEIPT_CACHE.lock();
    receipts.entries.clear();
    receipts.total_bytes = 0;
}

fn head_meta(view: &View) -> Result<ChangeMeta> {
    view.row("SELECT id, hash, tree, at, submission FROM changes ORDER BY id DESC LIMIT 1", ())?
        .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
}

fn project_hash(view: &View) -> Result<Hash> {
    if let Some(&hash) = view.project.memory.first.get() {
        return Ok(hash);
    }
    let hash: Hash = view
        .value("SELECT hash FROM changes WHERE id = 1", ())?
        .ok_or_else(|| err!("not_found", "There is no {} in this project.", ChangeId(1)).status(404))?;
    Ok(*view.project.memory.first.get_or_init(|| hash))
}

/// Receipts of what a computer doesn't have yet, oldest first, with as many bytes of contents as there is `room` for.
/// If it has to throw its own away, because something was `forgotten`, it gets as many as possible in their place.
pub fn receipts(project: &Project, knows: &[On], forgotten: Option<Millis>, room: u64) -> Result<Vec<(On, Arc<[u8]>)>> {
    project.read(|view| {
        let head = head_meta(view)?;
        let out = receipts_in(view, head, knows, None, forgotten, room, false)?;
        Ok(out.into_iter().map(|(on, _, bytes)| (on, bytes)).collect())
    })
}

fn receipts_in(
    view: &View,
    head: ChangeMeta,
    knows: &[On],
    precomputed_newest: Option<Option<(On, Hash)>>,
    forgotten: Option<Millis>,
    room: u64,
    need_hash: bool,
) -> Result<Vec<(On, Hash, Arc<[u8]>)>> {
    let forgotten_state = forgotten_state(view)?;
    let is_behind = !knows.is_empty() && forgotten.is_some_and(|at| at < forgotten_state.last);
    let best_known = if is_behind {
        None
    } else {
        match precomputed_newest {
            Some(best) => best,
            None => newest_with_tree(view, knows)?,
        }
    };
    let known = best_known.map_or(0, |(on, _)| on.0.0);
    let first_id = known.max(head.id.0.saturating_sub(MOST)).saturating_add(1);
    let Some(head_sub) = head.submission else {
        return Ok(vec![]);
    };
    if first_id > head.id.0 {
        return Ok(vec![]);
    }

    let head_id = head.id.0;
    let head_at = head.at;
    let plan: Vec<ReceiptPlan> = if first_id == head_id
        && let Some((before_on, before_tree)) = best_known
        && before_on.0.0 == head_id - 1
    {
        vec![ReceiptPlan {
            on: (head.id, head.hash),
            tree: head.tree,
            before: before_on,
            before_tree,
            sub_id: head_sub,
        }]
    } else {
        let mut metas = Vec::with_capacity((head_id - first_id + 2) as usize);
        metas.push(head);
        if head_id > 1 {
            let older: Vec<ChangeMeta> = view.rows(
                "SELECT id, hash, tree, at, submission FROM changes WHERE id BETWEEN ?1 AND ?2 ORDER BY id DESC",
                (first_id - 1, head_id - 1),
            )?;
            metas.extend(older);
        }

        let mut plan = Vec::with_capacity((head_id - first_id + 1) as usize);
        let mut idx = 0usize;
        for id in (first_id..=head_id).rev() {
            let change = metas
                .get(idx)
                .filter(|m| m.id == ChangeId(id))
                .ok_or_else(|| err!("not_found", "There is no {} in this project.", ChangeId(id)).status(404))?;
            if known == 0 && !is_behind && change.at < head_at - HOUR {
                break;
            }
            let Some(sub_id) = change.submission else { break };
            idx += 1;
            let before = metas
                .get(idx)
                .filter(|m| m.id == ChangeId(id - 1))
                .ok_or_else(|| err!("not_found", "There is no {} in this project.", ChangeId(id - 1)).status(404))?;
            plan.push(ReceiptPlan {
                on: (change.id, change.hash),
                tree: change.tree,
                before: (before.id, before.hash),
                before_tree: before.tree,
                sub_id,
            });
        }
        plan
    };
    if plan.is_empty() {
        return Ok(vec![]);
    }

    let seal_key = key(&view.project.dir)?;
    let project_hash = project_hash(view)?;
    let rows_sql = receipt_rows_sql(view)?;
    let lo_id = plan[plan.len() - 1].on.0.0;
    let joined_rows: Vec<JoinedRows> = view.rows(&rows_sql, (lo_id, head_id))?;
    if joined_rows.len() != plan.len() {
        return Err(err!("damaged", "Missing receipt rows for changes {lo_id}..={head_id}.").status(500));
    }

    let mut all = Vec::with_capacity(plan.len());
    let mut size: u64 = 0;
    for (item, joined) in plan.iter().zip(joined_rows) {
        if joined.change_id != item.on.0 {
            return Err(err!("not_found", "There is no {} in this project.", item.on.0).status(404));
        }
        if joined.sub_id.is_none() {
            return Err(err!("not_found", "There is no {} in this project.", item.sub_id).status(404));
        }
        let undoes = joined
            .undoes
            .map(|uid| {
                let hash = view
                    .value::<Hash>("SELECT hash FROM changes WHERE id = ?1", (uid,))?
                    .ok_or_else(|| err!("not_found", "There is no {uid} in this project.").status(404))?;
                Ok::<_, Error>((uid, hash))
            })
            .transpose()?;

        let cache_key = receipt_cache_key(
            &seal_key,
            project_hash,
            item.on,
            item.tree,
            item.before,
            item.before_tree,
            forgotten_state.sig,
            undoes,
            &joined.raw,
        );

        if let Some((blobs_total_bytes, sealed_bytes, sealed_hash)) = receipt_cache_get(cache_key, size, room, need_hash) {
            size += blobs_total_bytes;
            all.push((item.on, sealed_hash, sealed_bytes));
            continue;
        }

        let edits: Edits = diff_trees(view, item.before_tree, item.tree)?.into_iter().map(|d| (d.path, d.after)).collect();
        let mut unique_hashes: Vec<Hash> = edits.values().flatten().map(|file| file.hash).collect();
        unique_hashes.sort_unstable();
        unique_hashes.dedup();
        let mut sized: Vec<(u64, Hash)> = Vec::with_capacity(unique_hashes.len());
        for hash in unique_hashes {
            sized.push((view.size(hash)?, hash));
        }
        sized.sort_unstable();

        let size_before = size;
        let mut blobs = vec![];
        let mut all_blobs_fit = true;
        for (bytes, hash) in sized {
            // What is left out counts for nothing, or the changes before it would stay behind too, and nobody could use this one.
            let Some(next) = size.checked_add(bytes).filter(|&next| next <= room) else {
                all_blobs_fit = false;
                break;
            };
            size = next;
            if !forgotten_state.hashes.contains(&hash) {
                blobs.push((hash, view.blob(hash)?));
            }
        }
        let mut rows = Vec::with_capacity(RECEIPT_TABLES.len());
        for (table, raw) in RECEIPT_TABLES.into_iter().zip(joined.raw) {
            if let Some(json_str) = raw {
                rows.push((table.to_string(), serde_json::from_str::<Map<String, Value>>(&json_str)?));
            }
        }
        let receipt = pack(&Receipt { project: project_hash, on: item.on, before: item.before, rows, edits, undoes }, &blobs)?;
        let sealed_bytes = seal_with(&seal_key, &receipt);
        let sealed_hash = need_hash.then(|| Hash::of(&sealed_bytes));
        if all_blobs_fit {
            receipt_cache_put(cache_key, size - size_before, sealed_bytes.clone(), sealed_hash);
        }
        all.push((item.on, sealed_hash.unwrap_or(Hash([0; 32])), sealed_bytes));
    }
    all.reverse();
    Ok(all)
}

fn seal_with(seal_key: &[u8; 32], receipt: &[u8]) -> Arc<[u8]> {
    let mut out = Vec::with_capacity(32 + receipt.len());
    out.extend_from_slice(&seal(seal_key, receipt).0);
    out.extend_from_slice(receipt);
    out.into()
}

fn sealed(project: &Project, receipt: &[u8]) -> Result<Arc<[u8]>> {
    Ok(seal_with(&key(&project.dir)?, receipt))
}

/// For a computer that has last heard of something forgotten at this time, if there is more by now.
pub fn note(project: &Project, forgotten: Option<Millis>) -> Result<Option<Arc<[u8]>>> {
    if forgotten.is_none() {
        return Ok(None);
    }
    let note = project.read(|view| {
        let is_behind = forgotten < Some(forget::last(view)?);
        is_behind.then(|| Ok(Note { project: project_hash(view)?, gone: forget::all(view)? })).transpose()
    })?;
    note.map(|note| sealed(project, &pack(&note, &[])?)).transpose()
}

/// Puts the receipts into an answer about a directory. What landed while that was behind is in them, once for all
/// directories of a computer, so it doesn't travel again for each. If the computer hasn't got it after all, it asks.
pub fn along(project: &Project, knows: &[On], forgotten: Option<Millis>, desk: Option<&Desk>, answer: &mut Answer) -> Result<Vec<(On, Hash)>> {
    let Some(to) = &answer.desk else { return Ok(vec![]) };
    let was = desk.and_then(|desk| desk.on.first()).copied();
    let is = to.on;
    let may_dedup = was.is_some() && is.is_some() && !answer.blobs.is_empty();
    let (landed, new) = project.read(|view| {
        let head = head_meta(view)?;
        let precomputed_newest = if may_dedup { Some(newest_with_tree(view, knows)?) } else { None };
        let landed = if let (Some(Some((known, known_tree))), Some(was), Some(is)) = (precomputed_newest, was, is)
            && known.0 >= was.0
            && let Some(was_tree) = if was == known {
                Some(known_tree)
            } else {
                view.value::<Hash>("SELECT tree FROM changes WHERE id = ?1 AND hash = ?2", (was.0, was.1))?
            }
        {
            let is_tree = if is.0 == was.0 {
                was_tree
            } else if is.0 == head.id {
                head.tree
            } else {
                view.value::<Hash>("SELECT tree FROM changes WHERE id = ?1", (is.0,))?
                    .ok_or_else(|| err!("not_found", "There is no {} in this project.", is.0).status(404))?
            };
            if was_tree == is_tree {
                None
            } else {
                Some(diff_trees(view, was_tree, is_tree)?.into_iter().filter_map(|d| Some(d.after?.hash)).collect::<HashSet<Hash>>())
            }
        } else {
            None
        };
        let new = receipts_in(view, head, knows, precomputed_newest, forgotten, SENT_ALONG, true)?;
        Ok((landed, new))
    })?;
    if let Some(landed) = landed {
        answer.blobs.retain(|(hash, _)| !landed.contains(hash));
    }
    answer.blobs.reserve(new.len());
    let mut out = Vec::with_capacity(new.len());
    for (on, hash, receipt) in new {
        answer.blobs.push((hash, receipt));
        out.push((on, hash));
    }
    Ok(out)
}

/// A note or a receipt, and `None` if this hub hasn't made it.
type Opened = Option<(std::result::Result<Note, Receipt>, Blobs)>;

fn opened(project: &Project, sealed: &[u8]) -> Result<Opened> {
    let Some((its_seal, receipt)) = sealed.split_first_chunk::<32>() else { return Ok(None) };
    if Hash(*its_seal) != seal(&key(&project.dir)?, receipt) {
        return Ok(None);
    }
    unpack(receipt).map(|(receipt, blobs)| Some((Err(receipt), blobs))).or_else(|_| unpack(receipt).map(|(note, blobs)| Some((Ok(note), blobs))))
}

fn is_of(view: &View, first: Hash) -> Result<bool> {
    Ok(view.get_change(ChangeId(1))?.hash == first)
}

/// If this shows that the hub has lost something: when that was.
pub fn has_lost(project: &Project, sealed: &[u8]) -> Result<Option<i64>> {
    let Some((sealed, _)) = opened(project, sealed)? else { return Ok(None) };
    project.read(|view| match sealed {
        Ok(note) if is_of(view, note.project)? => Ok(forget::unknown(view, &note.gone)?.into_iter().map(|one| one.at).min()),
        Err(receipt) if is_of(view, receipt.project)? => Ok(receipt.rows.first().filter(|_| !is_known(view, receipt.on).unwrap_or(true)).and_then(|(_, change)| change.get("at")?.as_i64())),
        _ => Ok(None),
    })
}

/// What became of a receipt.
#[derive(Debug, PartialEq)]
pub enum Brought {
    /// Its change is on trunk, or on the way there.
    Kept,
    /// It isn't from this hub, or of another project.
    Wrong,
    /// Something is missing before it can be used: these contents, or the change before it.
    Needs(Vec<Hash>),
}

/// A computer brings a receipt, or the note.
pub fn bring(project: &Project, sealed: &[u8]) -> Result<Brought> {
    let Some((sealed, blobs)) = opened(project, sealed)? else { return Ok(Brought::Wrong) };
    let first = sealed.as_ref().map_or_else(|receipt| receipt.project, |note| note.project);
    if !project.read(|view| is_of(view, first))? {
        return Ok(Brought::Wrong);
    }
    let receipt = match sealed {
        Err(receipt) => receipt,
        Ok(note) => return forget::once_more(project, &note.gone).map(|()| Brought::Kept),
    };
    let work_out = |view: &View| {
        if is_known(view, receipt.on)? {
            return Ok(Err(Brought::Kept));
        }
        let Some((base, taken)) = stands_on(view, &[receipt.before])? else { return Ok(Err(Brought::Needs(vec![]))) };
        let from = tree_with(view, &base, &taken)?;
        let mut draft = Draft::new(view);
        let mut missing = BTreeSet::new();
        for hash in receipt.edits.values().flatten().map(|file| file.hash) {
            match blobs.get(&hash) {
                Some(data) => _ = draft.new.blobs.insert(hash, data.clone()),
                None if view.has(hash, false)? => {}
                None => _ = missing.insert(hash),
            }
        }
        if !missing.is_empty() {
            return Ok(Err(Brought::Needs(missing.into_iter().collect())));
        }
        let tree = draft.apply(from, &receipt.edits)?.tree;
        Ok(Ok((base, taken, [from, tree], view.pack(draft.new)?)))
    };
    let write = |tx: &Tx, plan: std::result::Result<Plan, Brought>, exactly: bool| {
        let (base, taken, trees, packed) = match plan {
            Ok(plan) => plan,
            Err(brought) => return Ok(Some(brought)),
        };
        if is_known(tx, receipt.on)? {
            return Ok(Some(Brought::Kept));
        }
        if !tx.put(&packed)? {
            return Ok(None);
        }
        if exactly { in_its_place(tx, &receipt)? } else { again(tx, &receipt, &base, taken, trees)? }
        if !project.memory.went_back.swap(true, Ordering::Relaxed) {
            tell(tx, &talk::here(tx)?)?;
        }
        Ok(Some(Brought::Kept))
    };
    match project.change(work_out, |tx, plan| write(tx, plan, true)) {
        Err(e) if e.is(ELSEWHERE) => project.change(work_out, |tx, plan| write(tx, plan, false)),
        done => done,
    }
}

type Plan = (Change, Vec<i64>, [Hash; 2], Packed);

pub fn tell(tx: &Tx, who: &[impl AsRef<str>]) -> Result<()> {
    talk::tell(tx, who, "The hub has lost what it heard last. What had landed comes back from the computers, and your edits are where they were. A message, a task or a save from the last minutes may be gone: say or do it again if it still matters.", None)
}

/// Whoever was sent away in the last minutes may be back: see [`People::went_back`].
///
/// [`People::went_back`]: crate::people::People::went_back
pub fn ask_owner(project: &Project, place: &Place) -> Result<()> {
    let text = format!("The hub has lost its last minutes. Whoever was sent away in them may be back, so nobody but {0} gets into {1} until {0} has said on its page who may.", place.owner, place.address());
    project.write(|tx| talk::tell(tx, std::slice::from_ref(&place.owner), &text, None))
}

/// Something else has its place, or what it stands on isn't there.
const ELSEWHERE: &str = "elsewhere";

/// Nothing has landed since, so it is the same change again, with the same number and all that belongs to it.
fn in_its_place(tx: &Tx, r: &Receipt) -> Result<()> {
    let head = tx.head()?;
    if (head.id, head.hash) != r.before {
        fail!(ELSEWHERE, "Something else has landed.");
    }
    let of = |table: &str| r.rows.iter().find(|(name, _)| name == table).map(|(_, row)| row);
    // What the change stands on refers to it, too.
    tx.run("PRAGMA defer_foreign_keys = ON", ())?;
    let is_new = of("tasks").map(|row| is_there(tx, "tasks", row)).transpose()? == Some(false);
    let (line, work) = (in_line(tx, r)?, active(tx, r)?);
    for (table, row) in &r.rows {
        if table != "changes" && !is_there(tx, table, row)? && is_used(tx, table, row)? {
            fail!(ELSEWHERE, "The number of it in {table} is something else by now.");
        }
        if (table != "tasks" || is_new) && (table != "workspaces" || work.is_none()) {
            set_row(tx, table, row)?;
        }
    }
    for (table, row) in &r.rows {
        if !is_whole(tx, table, row)? {
            fail!(ELSEWHERE, "It belongs to something that is gone.");
        }
    }
    let change = tx.get_change(r.on.0)?;
    let view: &View = tx;
    let deltas = diff_trees(view, head.tree, change.tree)?;
    let moved = renames(view, &deltas)?.into_iter().map(|(gone, new)| (&*new.path, &*gone.path)).collect();
    tx.touches(change.id, &deltas, &moved)?;
    // The snapshots that it was made on, and what its author has edited since, may be nowhere any more. What
    // counts is what has landed then, and the rest is in their directory.
    let made = line.as_ref().map_or((head.id, head.tree, change.tree, change.tree), |s| (s.base, s.as_handed()[0], s.handed, s.tree));
    tx.run(
        "UPDATE submissions SET base = ?2, base_tree = ?3, handed = ?4, tree = ?5, detail = json_remove(detail, '$.' || ?6) WHERE id = ?1",
        (change.submission, made.0, made.1, made.2, made.3, MADE_ON),
    )?;
    let s = tx.submission(change.submission.unwrap_or(SubmissionId(0)))?;
    if let Some(before) = work {
        if line.is_none() {
            let mut w = on_top(tx, &before, &change, [change.tree; 2], change.at)?;
            work::store(tx, Some(&before), &mut w, "", false)?;
        }
        work::landed(tx, &s, &change)?;
    } else {
        let mut w = tx.workspace(s.workspace)?;
        (w.base, w.base_tree, w.tree) = (change.id, change.tree, change.tree);
        w.conflicts.0.clear();
        // Edits of people that it has, as far as that is still known.
        w.taken.0 = tx.column("SELECT id FROM taken WHERE id IN (SELECT value FROM json_each(?1))", (&w.taken,))?;
        w.checkpoint = None;
        work::store(tx, None, &mut w, &format!("landed as {}", change.id), true)?;
        if w.state != WorkState::Active {
            work::close(tx, &w, w.state)?;
        } else {
            // They may be on something else by now. Their directory knows.
            tx.run("UPDATE agents SET workspace = NULL WHERE name = ?1", (&w.agent,))?;
        }
        taken::landed(tx, &s, change.id)?;
    }
    if let Some(undone) = s.undoes {
        landing::reopen(tx, &s, &change, undone)?;
    }
    if let Some(task) = change.task.filter(|_| !is_new && of("tasks").is_some_and(|row| row["state"] == "done")).map(|id| tx.task(id)).transpose()?.filter(|task| !task.is_over()) {
        tasks::finish(tx, task.id, &s.agent, &format!("{}: {}", change.id, change.summary))?;
    }
    reviews::over(tx, &s, &format!("has landed as {}", change.id))?;
    tx.event("landed", &s.agent, change.id, &change.summary)
}

/// What was handed in, if that is as it was when it landed.
fn in_line(view: &View, r: &Receipt) -> Result<Option<Submission>> {
    let Some((_, row)) = r.rows.iter().find(|(table, _)| table == "submissions") else { return Ok(None) };
    if is_there(view, "submissions", row)? { view.submission(SubmissionId(row["id"].as_i64().unwrap_or_default())).map(Some) } else { Ok(None) }
}

/// The work that it is from, if somebody may go on with it.
fn active(view: &View, r: &Receipt) -> Result<Option<Workspace>> {
    let Some((_, row)) = r.rows.iter().find(|(table, _)| table == "workspaces") else { return Ok(None) };
    let w = if is_there(view, "workspaces", row)? { Some(view.workspace(WorkspaceId(row["id"].as_i64().unwrap_or_default()))?) } else { None };
    Ok(w.filter(|w| w.state == WorkState::Active))
}

/// Work with what has landed of it. If the hub hasn't heard of it since, that is all there is. Otherwise nobody
/// knows any more what was handed in then, so both sides count, and where they differ its author has the say.
fn on_top(tx: &Tx, before: &Workspace, base: &Change, trees: [Hash; 2], landed: i64) -> Result<Workspace> {
    let mut w = Workspace { base: base.id, base_tree: trees[0], tree: trees[1], conflicts: Json(vec![]), ..before.clone() };
    if before.updated > landed {
        let mut draft = Draft::new(&**tx);
        let (tree, merged) = merging::merge(tx, &mut draft, before, before.base_tree, before.tree, trees[1])?;
        w.conflicts.0 = merging::unsettled(&draft, tree, &before.conflicts, &merged.conflicts)?;
        w.tree = tree;
        tx.put(&tx.pack(draft.new)?)?;
    }
    Ok(w)
}

/// Something else has landed since. So its author hands it in again, whether they are here or not, and it
/// goes through everything like any work.
fn again(tx: &Tx, r: &Receipt, base: &Change, mut before: Vec<i64>, trees: [Hash; 2]) -> Result<()> {
    let keep = |base: ChangeId, taken: &[i64]| tx.run("INSERT INTO lost (hash, base, taken) VALUES (?1, ?2, ?3)", (r.on.1, base, Json(taken))).map(drop);
    let of = |table: &str| r.rows.iter().find(|(name, row)| name == table && is_there(tx, table, row).unwrap_or(false)).map(|(_, row)| row["id"].as_i64().unwrap_or_default());
    let row = |table: &str| r.rows.iter().find(|(name, _)| name == table).map(|(_, row)| row).ok_or_else(|| err!("damaged", "The receipt of {} has no {table}.", r.on.0).status(500));
    let (change, handed) = (row("changes")?, row("submissions")?);
    // It was in line in what the hub has gone back to, and has landed once more.
    if let Some(change) = of("submissions").map(|id| tx.submission(SubmissionId(id))).transpose()?.and_then(|s| s.change) {
        return keep(change, &[]);
    }
    let text = |row: &Map<String, Value>, name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    let task = of("tasks").map(|id| tx.task(TaskId(id))).transpose()?.filter(|task| !task.is_over()).map(|task| task.id);
    let mut w = Workspace { base: base.id, base_tree: trees[0], tree: trees[1], task, ..work::blank(tx, &text(change, "agent"))? };
    w.undoes = r.undoes.map(|on| now_called(tx, on)).transpose()?.flatten();
    let old = active(tx, r)?;
    match &old {
        None => work::open(tx, &mut w)?,
        Some(old) => {
            (w.id, w.checkpoint, w.task) = (old.id, old.checkpoint, old.task);
            work::store(tx, Some(old), &mut w, "", false)?;
        }
    }
    let taken = taken::new(tx, w.id, trees, None)?;
    before.push(taken);
    keep(base.id, &before)?;
    let words = Words { summary: text(change, "summary"), why: text(change, "why"), ruled_out: text(change, "ruled_out"), proof: serde_json::from_str(&text(handed, "proof"))? };
    // If it came from Git, it is still the same commit.
    let mut detail: Map<String, Value> = serde_json::from_str::<Map<String, Value>>(&text(handed, "detail"))?.into_iter().filter(|(key, _)| key == "origin").collect();
    // What it takes back is on its way again too, and has no number yet.
    if let Some(on) = r.undoes.filter(|_| w.undoes.is_none()) {
        detail.insert(UNDOES.into(), serde_json::to_value(on)?);
    }
    let more = handed["more"].as_i64() == Some(1);
    let s = landing::hand_in(tx, &w, &text(change, "model"), words, more, detail)?;
    // It may have been in line already.
    tx.run("UPDATE submissions SET taken = json_insert(taken, '$[#]', ?2) WHERE id = ?1 AND ?2 NOT IN (SELECT value FROM json_each(taken))", (s.id, taken))?;
    // What its author has edited since goes on from there.
    if let Some(old) = &old {
        let before = tx.workspace(old.id)?;
        let mut now = Workspace { checkpoint: before.checkpoint, ..on_top(tx, old, base, trees, change["at"].as_i64().unwrap_or(0))? };
        work::store(tx, Some(&before), &mut now, "", false)?;
    }
    talk::tell(tx, &[&w.agent], &format!("The hub has forgotten your change \"{}\", which had landed, and others have landed something since. It is handed in again as {}.", short(&s.summary, 80), s.id), None)
}

/// The change that something takes back, by its hash too, as long as that has not landed again.
const UNDOES: &str = "undoes_lost";

/// What a change is called now. One that was handed in again has another number when it lands.
fn now_called(view: &View, on: On) -> Result<Option<ChangeId>> {
    if is_on_trunk(view, on)? {
        return Ok(Some(on.0));
    }
    let Some((base, taken)) = lost(view, on)? else { return Ok(None) };
    taken.last().map_or(Ok(Some(base)), |id| Ok(view.value("SELECT landed FROM taken WHERE id = ?1", (id,))?.flatten()))
}

/// Something is about to land. If it takes back a change that had lost its place, that is there by now.
pub fn undoes(tx: &Tx, s: &Submission) -> Result<Option<ChangeId>> {
    let Some(on) = s.detail.get(UNDOES).filter(|_| s.undoes.is_none()) else { return Ok(s.undoes) };
    let id = now_called(tx, serde_json::from_value(on.clone())?)?;
    tx.run("UPDATE submissions SET undoes = ?1 WHERE id = ?2", (id, s.id))?;
    Ok(id)
}

// --- Rows, whatever columns they have ---

/// Whether everything is there that a row refers to.
fn is_whole(view: &View, table: &str, row: &Map<String, Value>) -> Result<bool> {
    let refers: Vec<(String, String, Option<String>)> = view.rows("SELECT \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1)", (table,))?;
    for (other, from, to) in refers {
        let to = to.unwrap_or_else(|| "id".into());
        let sql = format!("SELECT 1 FROM {table} t WHERE id = ?1 AND {from} IS NOT NULL AND NOT EXISTS (SELECT 1 FROM {other} WHERE {to} = t.{from})");
        if view.value::<i64>(&sql, (row["id"].as_i64(),))?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn columns(view: &View, table: &str) -> Result<Vec<(String, bool)>> {
    view.rows("SELECT name, type = 'BLOB' FROM pragma_table_info(?1)", (table,))
}

fn set_row(tx: &Tx, table: &str, row: &Map<String, Value>) -> Result<()> {
    // Another version of the hub may have had other columns.
    let all: Vec<(String, bool)> = columns(tx, table)?.into_iter().filter(|(name, _)| row.contains_key(name)).collect();
    let names: Vec<&str> = all.iter().map(|(name, _)| &**name).collect();
    let values: Vec<String> = all.iter().map(|(name, is_blob)| if *is_blob { format!("unhex(?1 ->> '{name}')") } else { format!("?1 ->> '{name}'") }).collect();
    let changed: Vec<String> = names.iter().map(|name| format!("{name} = excluded.{name}")).collect();
    let sql = format!("INSERT INTO {table} ({}) SELECT {} WHERE true ON CONFLICT DO UPDATE SET {}", names.join(", "), values.join(", "), changed.join(", "));
    tx.run(&sql, (Json(row),)).map(drop)
}

fn is_used(view: &View, table: &str, row: &Map<String, Value>) -> Result<bool> {
    Ok(view.value::<i64>(&format!("SELECT 1 FROM {table} WHERE id = ?1"), (row["id"].as_i64(),))?.is_some())
}

/// Numbers are given out again after going back, but nothing else begins at the same millisecond.
fn is_there(view: &View, table: &str, row: &Map<String, Value>) -> Result<bool> {
    Ok(view.value::<i64>(&format!("SELECT 1 FROM {table} WHERE id = ?1 AND at = ?2"), (row["id"].as_i64(), row["at"].as_i64()))?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{Caller, Hub};
    use knujia_core::commands::Call;
    use knujia_core::objects::{FileRef, Kind};
    use knujia_core::reply::Reply;
    use knujia_core::wire::{Blobs, Move};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::hint::black_box;
    use std::time::Instant;
    use tempfile::TempDir;

    // --- Verbatim reference copies of original implementations for bit-for-bit differential tests ---

    fn ref_key(dir: &Path) -> Result<[u8; 32]> {
        static MAKING: Mutex<()> = Mutex::new(());
        let _one = MAKING.lock();
        let file = dir.join("seal");
        if let Ok(key) = std::fs::read(&file)
            && let Ok(key) = key.try_into()
        {
            return Ok(key);
        }
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
        let new = file.with_extension("new");
        let mut out = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
        out.write_all(&key)?;
        out.sync_all()?;
        std::fs::rename(new, file)?;
        Ok(key)
    }

    fn ref_newest(view: &View, of: &[On]) -> Result<Option<On>> {
        let on_trunk = of.iter().filter_map(|on| is_on_trunk(view, *on).map(|is| is.then_some(*on)).transpose());
        Ok(on_trunk.collect::<Result<Vec<_>>>()?.into_iter().max())
    }

    fn ref_columns(view: &View, table: &str) -> Result<Vec<(String, bool)>> {
        view.rows("SELECT name, type = 'BLOB' FROM pragma_table_info(?1)", (table,))
    }

    fn ref_row(view: &View, table: &str, id: i64) -> Result<Option<Map<String, Value>>> {
        let all: Vec<String> = ref_columns(view, table)?
            .into_iter()
            .map(|(name, is_blob)| if is_blob { format!("'{name}', hex({name})") } else { format!("'{name}', {name}") })
            .collect();
        Ok(view.value::<Json<Map<String, Value>>>(&format!("SELECT json_object({}) FROM {table} WHERE id = ?1", all.join(", ")), (id,))?.map(|row| row.0))
    }

    fn ref_sealed(project: &Project, receipt: &[u8]) -> Result<Arc<[u8]>> {
        Ok([&seal(&ref_key(&project.dir)?, receipt).0[..], receipt].concat().into())
    }

    fn ref_receipts(project: &Project, knows: &[On], forgotten: Option<Millis>, room: u64) -> Result<Vec<(On, Arc<[u8]>)>> {
        project.read(|view| {
            let head = view.head()?;
            let last = forget::last(view)?;
            let is_behind = !knows.is_empty() && forgotten.is_some_and(|at| at < last);
            let known = if is_behind { 0 } else { ref_newest(view, knows)?.map_or(0, |on| on.0.0) };
            let (mut all, mut size) = (vec![], 0);
            for id in (known.max(head.id.0 - MOST) + 1..=head.id.0).rev() {
                let change = view.get_change(ChangeId(id))?;
                if known == 0 && !is_behind && change.at < head.at - HOUR {
                    break;
                }
                let Some(submission) = change.submission.map(|id| view.submission(id)).transpose()? else { break };
                let before = view.get_change(ChangeId(id - 1))?;
                let edits: Edits = diff_trees(view, before.tree, change.tree)?.into_iter().map(|d| (d.path, d.after)).collect();
                let mut blobs = vec![];
                let of = |hash: Hash| Ok((view.size(hash)?, hash));
                for (bytes, hash) in edits.values().flatten().map(|file| of(file.hash)).collect::<Result<BTreeSet<_>>>()? {
                    if size + bytes > room {
                        break;
                    }
                    size += bytes;
                    if !forget::is_gone(view, hash)? {
                        blobs.push((hash, view.blob(hash)?));
                    }
                }
                let mut rows = vec![];
                for (table, id) in [
                    ("changes", Some(id)),
                    ("submissions", Some(submission.id.0)),
                    ("workspaces", Some(submission.workspace.0)),
                    ("tasks", change.task.map(|id| id.0)),
                ] {
                    rows.extend(id.map(|id| ref_row(view, table, id)).transpose()?.flatten().map(|row| (table.to_string(), row)));
                }
                let on = (change.id, change.hash);
                let undoes = submission.undoes.map(|id| Ok::<_, Error>((id, view.get_change(id)?.hash))).transpose()?;
                let receipt = pack(
                    &Receipt { project: view.get_change(ChangeId(1))?.hash, on, before: (before.id, before.hash), rows, edits, undoes },
                    &blobs,
                )?;
                all.push((on, ref_sealed(project, &receipt)?));
            }
            all.reverse();
            Ok(all)
        })
    }

    fn ref_along(project: &Project, knows: &[On], forgotten: Option<Millis>, desk: Option<&Desk>, answer: &mut Answer) -> Result<Vec<(On, Hash)>> {
        let Some(to) = &answer.desk else { return Ok(vec![]) };
        if let (Some(knows), Some(was), Some(is)) = (project.read(|view| ref_newest(view, knows))?, desk.and_then(|desk| desk.on.first()), to.on)
            && knows.0 >= was.0
            && !answer.blobs.is_empty()
        {
            let landed: HashSet<Hash> = project.read(|view| {
                if !is_on_trunk(view, *was)? {
                    return Ok(HashSet::new());
                }
                Ok(diff_trees(view, view.get_change(was.0)?.tree, view.get_change(is.0)?.tree)?.into_iter().filter_map(|d| Some(d.after?.hash)).collect())
            })?;
            answer.blobs.retain(|(hash, _)| !landed.contains(hash));
        }
        let new: Vec<_> = ref_receipts(project, knows, forgotten, SENT_ALONG)?.into_iter().map(|(on, receipt)| (on, Hash::of(&receipt), receipt)).collect();
        Ok(new
            .into_iter()
            .map(|(on, hash, receipt)| {
                answer.blobs.push((hash, receipt));
                (on, hash)
            })
            .collect())
    }

    // --- Test & benchmark fixtures ---

    struct Fixture {
        home: TempDir,
        _hub: Hub,
        project: Arc<Project>,
        who: Caller,
        files: BTreeMap<String, Arc<[u8]>>,
        base: BTreeMap<String, FileRef>,
        tree: Hash,
        workspace: Option<WorkspaceId>,
        on: Vec<On>,
        stamp: u64,
        turn: u64,
        call_id: u64,
    }

    impl Fixture {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let hub = Hub::open(home.path()).unwrap();
            let project = hub.create("p").unwrap();
            let head = project.read(|v| v.head()).unwrap();
            Self {
                home,
                _hub: hub,
                project,
                who: Caller::named("ann"),
                files: BTreeMap::new(),
                base: BTreeMap::new(),
                tree: head.tree,
                workspace: None,
                on: vec![(head.id, head.hash)],
                stamp: 1,
                turn: 0,
                call_id: 0,
            }
        }

        fn call(&mut self, command: &str, args: Value) -> Answer {
            self.call_id += 1;
            let now: BTreeMap<String, FileRef> =
                self.files.iter().map(|(path, data)| (path.clone(), FileRef { kind: Kind::File, hash: Hash::of(data) })).collect();
            let mut edits = Edits::new();
            let mut blobs = Blobs::new();
            for (path, file) in &now {
                if self.base.get(path) != Some(file) {
                    edits.insert(path.clone(), Some(*file));
                    blobs.insert(file.hash, self.files[path].clone());
                }
            }
            for path in self.base.keys() {
                if !now.contains_key(path) {
                    edits.insert(path.clone(), None);
                }
            }
            self.turn += 1;
            let desk = Desk {
                workspace: self.workspace,
                tree: self.tree,
                stamp: self.stamp,
                turn: self.turn,
                edits,
                on: self.on.clone(),
                ..Desk::default()
            };
            let call = Call::read(command, args).unwrap();
            let answer = self.project.call(&self.who, &self.call_id.to_string(), &call, Some(&desk), &blobs).unwrap();
            if let Some(to) = &answer.desk {
                let by_hash: Blobs = answer.blobs.iter().cloned().collect();
                for (path, file) in &to.files {
                    match file {
                        None => _ = self.files.remove(path),
                        Some(file) => _ = self.files.insert(path.clone(), by_hash[&file.hash].clone()),
                    }
                }
                self.on = to.on.map_or_else(Vec::new, |on| vec![on]);
                self.base = self.files.iter().map(|(path, data)| (path.clone(), FileRef { kind: Kind::File, hash: Hash::of(data) })).collect();
                self.tree = to.tree;
                self.workspace = to.workspace;
                self.stamp += 1;
                self.turn = 0;
            }
            answer
        }

        fn start(&mut self, what: &str) {
            self.call("start", json!({ "what": what }));
        }

        fn write(&mut self, path: &str, data: impl AsRef<[u8]>) {
            self.files.insert(path.to_string(), Arc::from(data.as_ref()));
        }

        fn remove(&mut self, path: &str) {
            self.files.remove(path);
        }

        fn land(&mut self, summary: &str, more: bool) {
            self.call("land", json!({ "summary": summary, "why": "Because.", "more": more }));
        }

        fn all_ons(&self) -> Vec<On> {
            self.project.read(|v| v.rows("SELECT id, hash FROM changes ORDER BY id", ())).unwrap()
        }
    }

    fn realistic_source(change_idx: usize, file_idx: usize, target_bytes: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(target_bytes + 128);
        let mut line = 0usize;
        while out.len() < target_bytes {
            let text = format!(
                "pub fn handle_change_{change_idx}_file_{file_idx}_step_{line}(input: u64) -> u64 {{ input.wrapping_mul({0}).wrapping_add({1}) }}\n",
                (change_idx * 31 + file_idx * 17 + line * 13 + 3),
                (change_idx ^ (file_idx << 8) ^ line),
            );
            out.extend_from_slice(text.as_bytes());
            line += 1;
        }
        out.truncate(target_bytes);
        out
    }

    fn assert_receipts_eq(project: &Project, knows: &[On], forgotten: Option<Millis>, room: u64, label: &str) {
        let expected = ref_receipts(project, knows, forgotten, room).unwrap();
        let actual = receipts(project, knows, forgotten, room).unwrap();
        assert_eq!(actual.len(), expected.len(), "{label}: receipt count mismatch");
        for (idx, ((a_on, a_bytes), (e_on, e_bytes))) in actual.iter().zip(expected.iter()).enumerate() {
            assert_eq!(a_on, e_on, "{label}[{idx}]: On mismatch");
            assert_eq!(a_bytes.as_ref(), e_bytes.as_ref(), "{label}[{idx}]: sealed receipt bytes differ");
        }
    }

    fn clone_answer(answer: &Answer) -> Answer {
        Answer {
            reply: answer.reply.clone(),
            desk: answer.desk.clone(),
            blobs: answer.blobs.clone(),
            until: answer.until.clone(),
        }
    }

    fn assert_along_eq(project: &Project, knows: &[On], forgotten: Option<Millis>, desk: Option<&Desk>, template: &Answer, label: &str) {
        let mut expected_ans = clone_answer(template);
        let mut actual_ans = clone_answer(template);
        let expected_landed = ref_along(project, knows, forgotten, desk, &mut expected_ans).unwrap();
        let actual_landed = along(project, knows, forgotten, desk, &mut actual_ans).unwrap();
        assert_eq!(actual_landed, expected_landed, "{label}: landed mismatch");
        assert_eq!(actual_ans.blobs.len(), expected_ans.blobs.len(), "{label}: blobs count mismatch");
        for (idx, ((a_hash, a_bytes), (e_hash, e_bytes))) in actual_ans.blobs.iter().zip(expected_ans.blobs.iter()).enumerate() {
            assert_eq!(a_hash, e_hash, "{label}: blob[{idx}] hash mismatch");
            assert_eq!(a_bytes.as_ref(), e_bytes.as_ref(), "{label}: blob[{idx}] bytes mismatch");
        }
    }

    fn median_us(runs: usize, mut setup: impl FnMut(), mut f: impl FnMut()) -> f64 {
        let mut samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            setup();
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        samples[runs / 2]
    }

    fn copy_dir_all(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dst = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_dir_all(&entry.path(), &dst);
            } else {
                std::fs::copy(entry.path(), dst).unwrap();
            }
        }
    }

    // --- Comprehensive differential equivalence tests ---

    #[test]
    fn receipts_match_reference_across_empty_single_and_multi_change_history() {
        let mut fx = Fixture::new();
        // Only C1 (Start, no submission).
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "fresh-empty");

        // Single change with task.
        fx.start("First task");
        fx.write("src/a.rs", "fn a() -> i32 { 1 }\n");
        fx.write("src/empty.txt", "");
        fx.land("Land first", true);
        let ons = fx.all_ons();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "single-cold");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "single-warm");
        assert_receipts_eq(&fx.project, &[ons[1]], None, SENT_ALONG, "single-already-known");

        // Multiple changes: shared workspace/task, duplicate blob hashes across two paths, deletions, loose change without task.
        fx.write("src/dup1.txt", "identical content across two files\n");
        fx.write("src/dup2.txt", "identical content across two files\n");
        fx.land("Duplicate blobs", false);

        fx.write("src/loose.rs", "pub const X: u32 = 42;\n");
        fx.remove("src/dup2.txt");
        fx.land("Loose deletion and add", false);

        for i in 0..5 {
            fx.start(&format!("Task {i}"));
            fx.write(&format!("src/m{i}.rs"), realistic_source(i, 0, 1024));
            fx.land(&format!("Change {i}"), false);
        }

        let ons = fx.all_ons();
        let newest_first: Vec<On> = ons.iter().copied().rev().collect();
        for (label, knows) in [
            ("multi-empty-cold", &[][..]),
            ("multi-empty-warm", &[][..]),
            ("multi-latest", &newest_first[..1]),
            ("multi-mid", &newest_first[3..6]),
            ("multi-old", &ons[1..3]),
        ] {
            assert_receipts_eq(&fx.project, knows, None, SENT_ALONG, label);
        }
    }

    #[test]
    fn receipts_match_reference_under_tight_room_partial_cutoffs() {
        let mut fx = Fixture::new();
        fx.start("Sized files");
        fx.write("zero.txt", "");
        fx.write("tiny.txt", "a".repeat(50));
        fx.write("small.txt", "b".repeat(200));
        fx.write("med.txt", "c".repeat(600));
        fx.land("First batch", false);

        fx.start("More sized files");
        fx.write("p1.txt", "d".repeat(120));
        fx.write("p2.txt", "e".repeat(450));
        fx.write("p3.txt", "f".repeat(1500));
        fx.land("Second batch", false);

        // First: tight room first (must not cache partial receipts), then generous, then tight again (must not return full cached receipt!).
        for room in [0u64, 1, 50, 120, 170, 400, 570, 620, 1000, 2070, 2500, 5000, SENT_ALONG, 400, 120, 0, SENT_ALONG] {
            assert_receipts_eq(&fx.project, &[], None, room, &format!("room-{room}"));
        }
    }

    #[test]
    fn receipts_invalidate_when_forgotten_changes_including_same_timestamp_forks() {
        let mut fx = Fixture::new();
        let person = Caller { name: "eva".into(), person: true, ..Caller::default() };
        fx.start("Secrets");
        fx.write("secret_a.txt", "super_secret_token_alpha_123456\n");
        fx.write("secret_b.txt", "super_secret_token_beta_789012\n");
        fx.land("Add secrets", false);

        fx.start("Remove secrets from trunk");
        fx.remove("secret_a.txt");
        fx.remove("secret_b.txt");
        fx.write("clean.txt", "clean file content\n");
        fx.land("Clean trunk", false);

        // Warm cache before any forget.
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "before-forget-cold");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "before-forget-warm");

        // Fork the hub (same seal key, same project hash, same trunk!) before forgetting.
        fx.project.db.settle().unwrap();
        let fork_dir = tempfile::tempdir().unwrap();
        copy_dir_all(fx.home.path(), fork_dir.path());
        let fork_hub = Hub::open(fork_dir.path()).unwrap();
        let fork_project = fork_hub.project("p").unwrap();

        // Forget secret_a in original hub via real forget command.
        let forget_call = Call::read("forget", json!({ "path": "secret_a.txt", "for_good": true })).unwrap();
        fx.project.call(&person, "forget-1", &forget_call, None, &Blobs::new()).unwrap();
        let last = fx.project.read(forget::last).unwrap();
        let ons = fx.all_ons();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-forget-none");
        assert_receipts_eq(&fx.project, &[ons[ons.len() - 1]], Some(0), SENT_ALONG, "after-forget-behind");
        assert_receipts_eq(&fx.project, &[ons[ons.len() - 1]], Some(last), SENT_ALONG, "after-forget-caught-up");

        // Insert an older timestamp row into `forgotten` (max(at) does NOT change — mimics once_more replay!).
        let hash_b = Hash::of(b"super_secret_token_beta_789012\n");
        fx.project
            .write(|tx| {
                tx.run(
                    "INSERT OR IGNORE INTO forgotten (hash, path, by, at) VALUES (?1, 'secret_b.txt', 'eva', ?2)",
                    (hash_b, last - 10),
                )
                .map(drop)
            })
            .unwrap();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-older-forgotten-row");

        // In the fork (same seal key & project hash!), insert a DIFFERENT forgotten hash at the EXACT SAME timestamp `last`!
        let hash_clean = Hash::of(b"clean file content\n");
        fork_project
            .write(|tx| {
                tx.run(
                    "INSERT OR IGNORE INTO forgotten (hash, path, by, at) VALUES (?1, 'clean.txt', 'eva', ?2)",
                    (hash_clean, last),
                )
                .map(drop)
            })
            .unwrap();
        assert_receipts_eq(&fork_project, &[], None, SENT_ALONG, "fork-same-timestamp-different-hash");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "orig-still-matches-after-fork");
    }

    #[test]
    fn receipts_invalidate_when_rows_mutate_after_landing() {
        let mut fx = Fixture::new();
        fx.start("Mutable task");
        fx.write("src/lib.rs", "pub fn v1() {}\n");
        fx.land("Step 1", true);

        // Warm the cache.
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "initial-cold");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "initial-warm");

        // Mutate task row after landing.
        fx.project.write(|tx| tx.run("UPDATE tasks SET title = 'Renamed task', result = 'updated' WHERE id = 1", ()).map(drop)).unwrap();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-task-update");

        // Mutate workspace row after landing (e.g. saving new edits on active workspace).
        fx.write("src/lib.rs", "pub fn v1() {}\npub fn v2() {}\n");
        fx.call("save", json!({ "note": "More work" }));
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-workspace-update");

        // Mutate submission row after landing.
        fx.project.write(|tx| tx.run("UPDATE submissions SET detail = json_set(detail, '$.checked', 1) WHERE id = 1", ()).map(drop)).unwrap();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-submission-update");

        // Mutate changes row after landing (e.g. background line/file counting).
        fx.project.write(|tx| tx.run("UPDATE changes SET added = 999, removed = 7 WHERE id = 2", ()).map(drop)).unwrap();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-change-update");
    }

    #[test]
    fn key_cache_invalidates_on_seal_replacement_rotation_corruption_and_deletion() {
        let mut fx = Fixture::new();
        fx.start("Key test");
        fx.write("a.txt", "hello\n");
        fx.land("One", false);

        let dir = fx.project.dir.clone();
        let seal_file = dir.join("seal");

        let k1 = key(&dir).unwrap();
        assert_eq!(k1, ref_key(&dir).unwrap());
        assert_eq!(key(&dir).unwrap(), k1);
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "key-v1");

        // Atomic rotation via rename (new inode).
        let k2 = [0xA5u8; 32];
        let tmp = seal_file.with_extension("rot");
        std::fs::write(&tmp, k2).unwrap();
        std::fs::rename(&tmp, &seal_file).unwrap();
        assert_eq!(key(&dir).unwrap(), k2);
        assert_eq!(ref_key(&dir).unwrap(), k2);
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "key-rotated");

        // Corrupt length -> regenerates valid 32-byte key.
        std::fs::write(&seal_file, b"too-short").unwrap();
        let k3 = key(&dir).unwrap();
        assert_ne!(k3, k2);
        assert_eq!(ref_key(&dir).unwrap(), k3);
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "key-regenerated-after-corrupt");

        // Delete seal file -> regenerates new 32-byte key.
        std::fs::remove_file(&seal_file).unwrap();
        let k4 = key(&dir).unwrap();
        assert_ne!(k4, k3);
        assert_eq!(ref_key(&dir).unwrap(), k4);
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "key-regenerated-after-delete");
    }

    #[test]
    fn newest_matches_reference_for_empty_partial_unordered_duplicate_and_off_trunk_knows() {
        let mut fx = Fixture::new();
        for i in 0..10 {
            fx.write("f.txt", format!("version {i}\n"));
            fx.land(&format!("v{i}"), false);
        }
        let ons = fx.all_ons();
        let bogus_same_id = (ons[9].0, Hash::of(b"wrong-hash-9"));
        let bogus_future = (ChangeId(999), Hash::of(b"future"));
        let bogus_low = (ChangeId(3), Hash::of(b"wrong-hash-3"));

        let cases: Vec<(&str, Vec<On>)> = vec![
            ("empty", vec![]),
            ("single-on-trunk", vec![ons[5]]),
            ("single-off-trunk", vec![bogus_future]),
            ("desc-all-on-trunk", ons.iter().copied().rev().collect()),
            ("asc-all-on-trunk", ons.clone()),
            ("desc-head-off-trunk", vec![bogus_future, bogus_same_id, ons[7], ons[3]]),
            ("all-off-trunk", vec![bogus_future, bogus_same_id, bogus_low]),
            ("duplicates-and-same-id-collision", vec![bogus_same_id, ons[9], bogus_same_id, ons[4], ons[9], ons[4]]),
            ("unordered-mixed", vec![ons[2], bogus_future, ons[8], bogus_low, ons[1], ons[6], bogus_same_id, ons[8]]),
        ];

        fx.project
            .read(|view| {
                for (label, knows) in &cases {
                    let expected = ref_newest(view, knows)?;
                    let actual = newest(view, knows)?;
                    assert_eq!(actual, expected, "{label}");
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn receipts_with_undoes_and_hour_cutoff_match_reference() {
        let mut fx = Fixture::new();
        fx.start("To undo");
        fx.write("a.txt", "before\n");
        fx.land("Good", false);

        fx.start("Bad change");
        fx.write("a.txt", "bad\n");
        fx.land("Bad", false);

        fx.call("undo", json!({ "what": "C3", "why": "Revert bad change." }));
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "undo-cold");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "undo-warm");

        // Backdate C2 and C3 beyond HOUR relative to head (C4).
        let head_at = fx.project.read(|v| Ok(v.head()?.at)).unwrap();
        fx.project.write(|tx| tx.run("UPDATE changes SET at = ?1 WHERE id IN (2, 3)", (head_at - HOUR - 1_000,)).map(drop)).unwrap();
        // known == 0 && !is_behind stops before C3.
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "hour-cutoff-known-empty");
        // is_behind == true ignores HOUR cutoff.
        fx.project
            .write(|tx| tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'x.txt', 'eva', 500)", (Hash::of(b"x"),)).map(drop))
            .unwrap();
        let ons = fx.all_ons();
        assert_receipts_eq(&fx.project, &[ons[3]], Some(100), SENT_ALONG, "hour-cutoff-ignored-when-behind");
    }

    #[test]
    fn along_matches_reference_across_blob_deduplication_cases() {
        let mut fx = Fixture::new();
        fx.start("One");
        fx.write("a.txt", "alpha v1\n");
        fx.write("b.txt", "beta v1\n");
        fx.land("One", false);

        fx.start("Two");
        fx.write("a.txt", "alpha v2\n");
        fx.write("c.txt", "gamma v1\n");
        fx.land("Two", false);

        let ons = fx.all_ons();
        let c1 = ons[0];
        let c2 = ons[1];
        let c3 = ons[2];
        let h_a2 = Hash::of(b"alpha v2\n");
        let h_c1 = Hash::of(b"gamma v1\n");
        let h_extra = Hash::of(b"unlanded local blob\n");

        let mk_answer = |desk_move: Option<Move>, blobs: Vec<(Hash, Arc<[u8]>)>| Answer {
            reply: Reply::default(),
            desk: desk_move,
            blobs,
            until: vec![],
        };
        let tree_c3 = fx.project.read(|v| Ok(v.get_change(c3.0)?.tree)).unwrap();
        let move_to_c3 = Move { workspace: None, tree: tree_c3, on: Some(c3), files: BTreeMap::new(), left_out: BTreeMap::new() };
        let move_no_on = Move { on: None, ..move_to_c3.clone() };
        let blobs_mixed: Vec<(Hash, Arc<[u8]>)> = vec![
            (h_a2, Arc::from(&b"alpha v2\n"[..])),
            (h_extra, Arc::from(&b"unlanded local blob\n"[..])),
            (h_c1, Arc::from(&b"gamma v1\n"[..])),
        ];

        // 1. answer.desk is None.
        assert_along_eq(&fx.project, &[c2], None, None, &mk_answer(None, blobs_mixed.clone()), "no-answer-desk");

        // 2. desk is None.
        assert_along_eq(&fx.project, &[c2], None, None, &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()), "no-request-desk");

        // 3. to.on is None.
        let desk_at_c2 = Desk { on: vec![c2], ..Desk::default() };
        assert_along_eq(&fx.project, &[c2], None, Some(&desk_at_c2), &mk_answer(Some(move_no_on), blobs_mixed.clone()), "to-on-none");

        // 4. knows >= was, was on trunk, mixed blobs -> strips landed (h_a2, h_c1), keeps h_extra, appends C3 receipt!
        assert_along_eq(
            &fx.project,
            &[c2],
            None,
            Some(&desk_at_c2),
            &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()),
            "dedup-strip-cold",
        );
        // Same again with warm cache!
        assert_along_eq(
            &fx.project,
            &[c2],
            None,
            Some(&desk_at_c2),
            &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()),
            "dedup-strip-warm",
        );

        // 5. knows < was -> must NOT strip blobs!
        assert_along_eq(
            &fx.project,
            &[c1],
            None,
            Some(&desk_at_c2),
            &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()),
            "knows-below-was",
        );

        // 6. was NOT on trunk (wrong hash) -> must NOT strip blobs!
        let desk_off_trunk = Desk { on: vec![(c2.0, Hash::of(b"not-trunk"))], ..Desk::default() };
        assert_along_eq(
            &fx.project,
            &[c3, c2],
            None,
            Some(&desk_off_trunk),
            &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()),
            "was-off-trunk",
        );

        // 7. was == is (already at c3) -> nothing stripped, no new receipts.
        let desk_at_c3 = Desk { on: vec![c3], ..Desk::default() };
        assert_along_eq(
            &fx.project,
            &[c3, c2],
            None,
            Some(&desk_at_c3),
            &mk_answer(Some(move_to_c3.clone()), blobs_mixed.clone()),
            "was-equals-is",
        );

        // 8. Empty answer.blobs with knows=[c2] -> appends C3 receipt cleanly.
        assert_along_eq(&fx.project, &[c2], None, Some(&desk_at_c2), &mk_answer(Some(move_to_c3), vec![]), "empty-blobs");
    }

    #[test]
    fn key_cache_stays_bounded_to_cap() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..(KEY_CACHE_CAP + 32) {
            let dir = root.path().join(format!("hub_{i}"));
            std::fs::create_dir(&dir).unwrap();
            let k = key(&dir).unwrap();
            assert_eq!(k, ref_key(&dir).unwrap());
            assert!(KEY_CACHE.lock().entries.len() <= KEY_CACHE_CAP);
        }
    }

    #[test]
    fn receipt_and_sql_caches_stay_strictly_bounded() {
        // Entry cap enforcement (> 64 entries).
        for i in 0..(RECEIPT_CACHE_CAP + 40) {
            let k = Hash::of_parts(&[b"cap-entry-", &(i as u64).to_le_bytes()]);
            let payload: Arc<[u8]> = vec![(i & 0xff) as u8; 1024].into();
            receipt_cache_put(k, 1024, payload, None);
            let cache = RECEIPT_CACHE.lock();
            assert!(cache.entries.len() <= RECEIPT_CACHE_CAP);
            assert!(cache.total_bytes <= RECEIPT_CACHE_MAX_BYTES);
        }
        // Byte cap enforcement (> 16 MiB total using 3 MiB entries).
        for i in 0..10u64 {
            let k = Hash::of_parts(&[b"cap-big-", &i.to_le_bytes()]);
            let payload: Arc<[u8]> = vec![0x55; 3 << 20].into();
            receipt_cache_put(k, 3 << 20, payload, None);
            let cache = RECEIPT_CACHE.lock();
            assert!(cache.entries.len() <= RECEIPT_CACHE_CAP);
            assert!(cache.total_bytes <= RECEIPT_CACHE_MAX_BYTES);
        }
        // Single entry > 4 MiB must bypass the cache completely.
        let huge_key = Hash::of(b"oversized-receipt-entry-unique");
        let huge_payload: Arc<[u8]> = vec![0xAA; RECEIPT_CACHE_MAX_ENTRY_BYTES + 1].into();
        receipt_cache_put(huge_key, huge_payload.len() as u64, huge_payload, None);
        assert!(receipt_cache_get(huge_key, 0, SENT_ALONG, false).is_none());
        assert!(RECEIPT_CACHE.lock().total_bytes <= RECEIPT_CACHE_MAX_BYTES);

        // ROW_SQL_CACHE stays bounded and prunes dropped projects.
        for _ in 0..8 {
            let fx = Fixture::new();
            fx.project.read(receipt_rows_sql).unwrap();
            assert!(ROW_SQL_CACHE.lock().entries.len() <= ROW_SQL_CACHE_CAP);
        }
    }

    #[test]
    fn receipts_invalidate_when_table_schema_changes() {
        let mut fx = Fixture::new();
        fx.start("Schema change");
        fx.write("a.txt", "hello\n");
        fx.land("One", false);

        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "before-alter-cold");
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "before-alter-warm");

        fx.project.write(|tx| tx.run("ALTER TABLE tasks ADD COLUMN extra TEXT NOT NULL DEFAULT 'v2'", ()).map(drop)).unwrap();
        assert_receipts_eq(&fx.project, &[], None, SENT_ALONG, "after-alter");
    }

    /// Reproducible `--release` benchmark for `back::receipts` and `back::along` (median of 5 runs):
    /// `cargo test -p knujia-hub --release --lib back::tests::bench_back_receipts_and_along -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_back_receipts_and_along() {
        let mut fx = Fixture::new();
        for c in 0..50 {
            fx.start(&format!("Task {c}"));
            for f in 0..5 {
                fx.write(&format!("src/mod_{f}.rs"), realistic_source(c, f, 16 * 1024));
            }
            fx.land(&format!("Land change {c}"), false);
        }

        let ons = fx.all_ons();
        assert_eq!(ons.len(), 51, "1 Start + 50 landed changes");
        let head = *ons.last().unwrap();
        let prev = ons[ons.len() - 2];
        // 50 entries in `knows` covering C1..=C50 (newest first, leaving only C51 new).
        let knows_50: Vec<On> = ons[..50].iter().copied().rev().collect();
        assert_eq!(knows_50.len(), 50);

        // 1. receipts_50_changes_cold (50 changes, cold cache, knows = []).
        let cold_50_us = median_us(
            5,
            clear_caches,
            || {
                let res = receipts(&fx.project, &[], None, SENT_ALONG).unwrap();
                assert_eq!(res.len(), 50);
                black_box(res.len());
            },
        );

        // Warm up caches once before warm benchmarks.
        let warm_check = receipts(&fx.project, &[], None, SENT_ALONG).unwrap();
        assert_eq!(warm_check.len(), 50);

        // 2. receipts_50_changes_warm (50 changes, warm cache, knows = []).
        const WARM_50_ITERS: usize = 5;
        let warm_50_us = median_us(
            5,
            || {},
            || {
                for _ in 0..WARM_50_ITERS {
                    let res = receipts(&fx.project, &[], None, SENT_ALONG).unwrap();
                    assert_eq!(res.len(), 50);
                    black_box(res.len());
                }
            },
        ) / WARM_50_ITERS as f64;

        // 3. receipts_1_new_change_warm (1 new change, 50 entries in `knows`, warm cache).
        const WARM_1_ITERS: usize = 50;
        let warm_1_us = median_us(
            5,
            || {},
            || {
                for _ in 0..WARM_1_ITERS {
                    let res = receipts(&fx.project, &knows_50, None, SENT_ALONG).unwrap();
                    assert_eq!(res.len(), 1);
                    black_box(res.len());
                }
            },
        ) / WARM_1_ITERS as f64;

        // 4. along_1_new_change_warm (`back::along` end-to-end with 50 `knows` and warm cache).
        let head_tree = fx.project.read(|v| Ok(v.get_change(head.0)?.tree)).unwrap();
        let prev_tree = fx.project.read(|v| Ok(v.get_change(prev.0)?.tree)).unwrap();
        let landed_blobs: Vec<(Hash, Arc<[u8]>)> = fx
            .project
            .read(|v| {
                let mut out = vec![];
                for d in diff_trees(v, prev_tree, head_tree)? {
                    if let Some(file) = d.after {
                        out.push((file.hash, v.blob(file.hash)?));
                    }
                }
                Ok(out)
            })
            .unwrap();
        assert_eq!(landed_blobs.len(), 5);
        let desk = Desk { on: vec![prev], ..Desk::default() };
        let template = Answer {
            reply: Reply::default(),
            desk: Some(Move { workspace: None, tree: head_tree, on: Some(head), files: BTreeMap::new(), left_out: BTreeMap::new() }),
            blobs: landed_blobs,
            until: vec![],
        };
        // Prime `along` once so lazy receipt hashes are warm too.
        let mut prime = clone_answer(&template);
        let primed = along(&fx.project, &knows_50, None, Some(&desk), &mut prime).unwrap();
        assert_eq!(primed.len(), 1);

        const ALONG_ITERS: usize = 50;
        let along_1_us = median_us(
            5,
            || {},
            || {
                for _ in 0..ALONG_ITERS {
                    let mut answer = clone_answer(&template);
                    let res = along(&fx.project, &knows_50, None, Some(&desk), &mut answer).unwrap();
                    assert_eq!(res.len(), 1);
                    black_box(answer.blobs.len());
                }
            },
        ) / ALONG_ITERS as f64;

        eprintln!("BENCH back receipts & along (50 changes x 5 x 16 KiB, median of 5 runs):");
        eprintln!("  receipts_50_changes_cold:   {:10.2} us ({:7.3} ms)", cold_50_us, cold_50_us / 1e3);
        eprintln!("  receipts_50_changes_warm:   {:10.2} us ({:7.3} ms)", warm_50_us, warm_50_us / 1e3);
        eprintln!("  receipts_1_new_change_warm: {:10.2} us ({:7.3} ms)", warm_1_us, warm_1_us / 1e3);
        eprintln!("  along_1_new_change_warm:    {:10.2} us ({:7.3} ms)", along_1_us, along_1_us / 1e3);
    }
}
