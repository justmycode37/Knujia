//! A hub that has gone back in time: its computer has failed before its newest minute was kept elsewhere, or
//! somebody has put a copy in its place. The computers that it works with still know what had landed since. So
//! with every answer they get a receipt of each new change: all there is about it, under a seal that only this
//! hub can make. Without the seal, somebody could bring in what no check and no reviewer has seen.

use crate::landing::{self, Words};
use crate::hub::Answer;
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
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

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

/// Lies next to the data of the projects and is made once, so it goes back with them and stays the same.
pub fn key(dir: &Path) -> Result<[u8; 32]> {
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

/// The newest of these that is on trunk.
fn newest(view: &View, of: &[On]) -> Result<Option<On>> {
    let on_trunk = of.iter().filter_map(|on| is_on_trunk(view, *on).map(|is| is.then_some(*on)).transpose());
    Ok(on_trunk.collect::<Result<Vec<_>>>()?.into_iter().max())
}

/// Receipts of what a computer doesn't have yet, oldest first, with as many bytes of contents as there is `room` for.
/// If it has to throw its own away, because something was `forgotten`, it gets as many as possible in their place.
pub fn receipts(project: &Project, knows: &[On], forgotten: Option<Millis>, room: u64) -> Result<Vec<(On, Arc<[u8]>)>> {
    project.read(|view| {
        let head = view.head()?;
        let last = forget::last(view)?;
        let is_behind = !knows.is_empty() && forgotten.is_some_and(|at| at < last);
        let known = if is_behind { 0 } else { newest(view, knows)?.map_or(0, |on| on.0.0) };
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
                // What is left out counts for nothing, or the changes before it would stay behind too, and nobody could use this one.
                if size + bytes > room {
                    break;
                }
                size += bytes;
                if !forget::is_gone(view, hash)? {
                    blobs.push((hash, view.blob(hash)?));
                }
            }
            let mut rows = vec![];
            for (table, id) in [("changes", Some(id)), ("submissions", Some(submission.id.0)), ("workspaces", Some(submission.workspace.0)), ("tasks", change.task.map(|id| id.0))] {
                rows.extend(id.map(|id| row(view, table, id)).transpose()?.flatten().map(|row| (table.to_string(), row)));
            }
            let on = (change.id, change.hash);
            let undoes = submission.undoes.map(|id| Ok::<_, Error>((id, view.get_change(id)?.hash))).transpose()?;
            let receipt = pack(&Receipt { project: view.get_change(ChangeId(1))?.hash, on, before: (before.id, before.hash), rows, edits, undoes }, &blobs)?;
            all.push((on, sealed(project, &receipt)?));
        }
        all.reverse();
        Ok(all)
    })
}

fn sealed(project: &Project, receipt: &[u8]) -> Result<Arc<[u8]>> {
    Ok([&seal(&key(&project.dir)?, receipt).0[..], receipt].concat().into())
}

/// For a computer that has last heard of something forgotten at this time, if there is more by now.
pub fn note(project: &Project, forgotten: Option<Millis>) -> Result<Option<Arc<[u8]>>> {
    let note = project.read(|view| {
        let is_behind = forgotten < Some(forget::last(view)?) && forgotten.is_some();
        is_behind.then(|| Ok(Note { project: view.get_change(ChangeId(1))?.hash, gone: forget::all(view)? })).transpose()
    })?;
    note.map(|note| sealed(project, &pack(&note, &[])?)).transpose()
}

/// Puts the receipts into an answer about a directory. What landed while that was behind is in them, once for all
/// directories of a computer, so it doesn't travel again for each. If the computer hasn't got it after all, it asks.
pub fn along(project: &Project, knows: &[On], forgotten: Option<Millis>, desk: Option<&Desk>, answer: &mut Answer) -> Result<Vec<(On, Hash)>> {
    let Some(to) = &answer.desk else { return Ok(vec![]) };
    if let (Some(knows), Some(was), Some(is)) = (project.read(|view| newest(view, knows))?, desk.and_then(|desk| desk.on.first()), to.on)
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
    let new: Vec<_> = receipts(project, knows, forgotten, SENT_ALONG)?.into_iter().map(|(on, receipt)| (on, Hash::of(&receipt), receipt)).collect();
    Ok(new.into_iter().map(|(on, hash, receipt)| {
        answer.blobs.push((hash, receipt));
        (on, hash)
    }).collect())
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

fn row(view: &View, table: &str, id: i64) -> Result<Option<Map<String, Value>>> {
    let all: Vec<String> = columns(view, table)?.into_iter().map(|(name, is_blob)| if is_blob { format!("'{name}', hex({name})") } else { format!("'{name}', {name}") }).collect();
    Ok(view.value::<Json<Map<String, Value>>>(&format!("SELECT json_object({}) FROM {table} WHERE id = ?1", all.join(", ")), (id,))?.map(|row| row.0))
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
