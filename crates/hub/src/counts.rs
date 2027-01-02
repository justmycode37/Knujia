//! How much changed. A line counts if the files of a change have it more often than before, whatever
//! its spaces, so moving code around and indenting it count nothing. What no person wrote or reads as
//! text counts only as a file.

use crate::called::person_behind;
use crate::people::People;
use crate::project::{Project, View};
use crate::view::about;
use crate::rows::{Change, ChangeKind};
use knujia_core::Result;
use knujia_core::diff::is_text;
use knujia_core::ids::ChangeId;
use knujia_core::merge::renames;
use knujia_core::objects::{Delta, EMPTY_TREE, FileRef, Kind, Source, diff_trees};
use knujia_core::sealed::shown;
use knujia_core::time::day;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Nobody edits more files than this at once. A program does, or it is somebody else's code that came in.
const MANY: usize = 5_000;
/// A file that is larger has data in it, or a program wrote it.
pub(crate) const LARGE: u64 = 256 << 10;
/// What `knujia connect` writes, and disconnect takes out again. These files have settings in them and nothing to read.
pub const SETTINGS: [&str; 5] = [".agents/mcp_config.json", ".agents/hooks.json", ".codex/config.toml", ".mcp.json", ".claude/settings.json"];
/// Where its part of AGENTS.md begins and ends, the rest of which is somebody's.
pub const SECTION: [&str; 2] = ["<!-- knujia: written by \"knujia connect\", removed by \"knujia disconnect\" -->", "<!-- end of knujia -->"];
/// Whoever lands doesn't wait for more files than this to be counted.
pub const FEW: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counted {
    pub files: i64,
    pub added: i64,
    pub removed: i64,
}

/// What a change has of numbers when it lands. The rest comes a little later, see [`Project::count`].
pub fn at_once(view: &View, change: &mut Change, deltas: &[Delta], moved: usize) -> Result<()> {
    if change.kind != ChangeKind::Import {
        change.person = person_behind(view, &change.agent, &change.detail)?;
        change.day = Some(day(change.at, view.project.memory.presence.zone(&change.agent)));
    }
    if change.kind != ChangeKind::Import && deltas.len() <= FEW {
        keep(change, count(view, deltas, moved)?);
    }
    Ok(())
}

/// What several changes come to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub changes: i64,
    pub added: i64,
    pub removed: i64,
}

impl Sum {
    pub(crate) fn add(&mut self, other: Sum) {
        (self.changes, self.added, self.removed) = (self.changes + other.changes, self.added + other.added, self.removed + other.removed);
    }
}

/// Whoever has contributed something.
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    /// An agent or a person.
    pub name: String,
    /// For which person of the hub it counts, if that was known when it landed.
    pub person: Option<String>,
}

/// For outsiders only what came after `begins` counts, see [`crate::people::Place::begins`].
impl View<'_> {
    /// Every day since this one on which something landed, the oldest first.
    pub fn days(&self, since: i64, begins: Option<ChangeId>) -> Result<Vec<(i64, Sum)>> {
        let rows: Vec<(i64, i64, i64, i64)> = self.rows(&format!("SELECT day, {SUMS} GROUP BY day ORDER BY day"), (since, begins))?;
        Ok(rows.into_iter().map(|(day, changes, added, removed)| (day, Sum { changes, added, removed })).collect())
    }

    /// What everybody has contributed since this day, without the authors that only Git knows.
    pub fn contributed(&self, since: i64, begins: Option<ChangeId>) -> Result<Vec<(Who, Sum)>> {
        let rows: Vec<(String, Option<String>, i64, i64, i64)> = self.rows(&format!("SELECT agent, person, {SUMS} AND kind <> 'import' GROUP BY agent, person ORDER BY agent, person"), (since, begins))?;
        Ok(rows.into_iter().map(|(name, person, changes, added, removed)| (Who { name, person }, Sum { changes, added, removed })).collect())
    }
}

impl View<'_> {
    /// The same for every day on which they landed something, each one's together and the oldest first.
    pub fn contributed_by_day(&self, begins: Option<ChangeId>) -> Result<Vec<(Who, i64, Sum)>> {
        let rows: Vec<(String, Option<String>, i64, i64, i64, i64)> = self.rows(&format!("SELECT agent, person, day, {SUMS} AND kind <> 'import' GROUP BY agent, person, day ORDER BY agent, person, day"), (0, begins))?;
        Ok(rows.into_iter().map(|(name, person, day, changes, added, removed)| (Who { name, person }, day, Sum { changes, added, removed })).collect())
    }
}

/// Every change that landed is one, also one that takes another back, and that other one. Only the list of Today leaves
/// both out, as there is nothing new to see.
const SUMS: &str = "count(*), ifnull(sum(added), 0), ifnull(sum(removed), 0) FROM changes WHERE day >= ?1 AND id > ifnull(?2, 0) AND kind <> 'start'";

/// Across projects. `by` is who asks: they get what they may see, which for `None` is what is public.
impl People {
    /// What somebody and their agents have landed, by day with the oldest first, and by project.
    pub fn contributed(&self, person: &str, by: Option<&str>) -> Result<(Vec<(i64, Sum)>, HashMap<i64, Sum>)> {
        let sql = "SELECT day, d.project, iif(m.person IS NULL, open_changes, changes) AS n, iif(m.person IS NULL, open_added, added), iif(m.person IS NULL, open_removed, removed)
                   FROM days d JOIN projects p ON p.id = d.project AND p.gone IS NULL LEFT JOIN members m ON m.project = p.id AND m.person = ?2 WHERE d.person = ?1 AND n > 0 ORDER BY day";
        self.read(|db| {
            let mut all = db.prepare_cached(sql)?;
            let mut rows = all.query((person, by))?;
            let (mut days, mut projects): (Vec<(i64, Sum)>, HashMap<i64, Sum>) = Default::default();
            while let Some(row) = rows.next()? {
                let (day, sum) = (row.get(0)?, Sum { changes: row.get(2)?, added: row.get(3)?, removed: row.get(4)? });
                if days.last().is_none_or(|(last, _)| *last != day) {
                    days.push((day, Sum::default()));
                }
                [&mut days.last_mut().expect("there is this one").1, projects.entry(row.get(1)?).or_default()].into_iter().for_each(|all| all.add(sum));
            }
            Ok((days, projects))
        })
    }
}

fn keep(change: &mut Change, counted: Counted) {
    (change.files, change.added, change.removed) = (Some(counted.files), Some(counted.added), Some(counted.removed));
}

pub fn count(view: &View, deltas: &[Delta], moved: usize) -> Result<Counted> {
    let mut lines: HashMap<u64, i64> = HashMap::new();
    let hasher = RandomState::new();
    let mut line: Vec<u8> = vec![];
    for delta in deltas.iter().filter(|_| deltas.len() <= MANY) {
        let is_same = delta.before.map(|file| file.hash) == delta.after.map(|file| file.hash);
        if is_same || is_made(&delta.path) || SETTINGS.contains(&&*delta.path) {
            continue;
        }
        let sides = [(delta.before, -1), (delta.after, 1)].into_iter().filter_map(|(file, sign)| Some((file?, sign)));
        // If one of them is no text, the other says nothing either.
        let Some(sides) = sides.map(|(file, sign)| Ok(text(view, file)?.map(|text| (text, sign)))).collect::<Result<Option<Vec<_>>>>()? else { continue };
        for (text, sign) in sides {
            let mut is_ours = false;
            for all in text.split(|c| *c == b'\n') {
                let [begins, ends] = SECTION.map(|mark| all.trim_ascii_end() == mark.as_bytes());
                is_ours |= begins;
                if is_ours {
                    is_ours = !ends;
                    continue;
                }
                line.clear();
                line.extend(all.iter().filter(|c| !c.is_ascii_whitespace()));
                if !line.is_empty() {
                    *lines.entry(hasher.hash_one(&line)).or_default() += sign;
                }
            }
        }
    }
    let sum = |sign: i64| lines.values().map(|n| (n * sign).max(0)).sum();
    Ok(Counted { files: (deltas.len() - moved) as i64, added: sum(1), removed: sum(-1) })
}

fn text(view: &View, file: FileRef) -> Result<Option<Arc<[u8]>>> {
    if file.kind == Kind::Link || view.size(file.hash)? > LARGE {
        return Ok(None);
    }
    let data = shown(view, file)?;
    // Many programs say so at the beginning.
    let head = String::from_utf8_lossy(&data[..data.len().min(500)]).to_lowercase();
    let is_made = ["@generated", "do not edit", "automatically generated", "autogenerated"].iter().any(|sign| head.contains(sign));
    Ok(Some(data).filter(|data| is_text(data) && !is_made))
}

/// Whether a file with this name is only ever written by programs.
pub(crate) fn is_made(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [".lock", ".lockb", "-lock.json", "-lock.yaml", "go.sum", ".pb.go", "_pb2.py", ".min.js", ".min.css", ".map"].iter().any(|end| name.ends_with(end))
}

impl Project {
    /// Counts what isn't counted yet: large changes, and those from before anybody did.
    pub fn count(&self, stopped: &dyn Fn() -> bool) -> Result<()> {
        loop {
            let left: Vec<Change> = self.read(|view| view.all("WHERE files IS NULL ORDER BY id DESC LIMIT 50", ()))?;
            if left.is_empty() {
                return self.tell();
            }
            if stopped() {
                return Ok(());
            }
            let mut done = vec![];
            for mut change in left {
                // Old contents may be gone or damaged, and then there is nothing to count.
                let counted = self.read(|view| {
                    let before = if change.id.0 > 1 { view.get_change(ChangeId(change.id.0 - 1))?.tree } else { *EMPTY_TREE };
                    let deltas = diff_trees(view, before, change.tree)?;
                    count(view, &deltas, renames(view, &deltas)?.len())
                });
                keep(&mut change, counted.unwrap_or_default());
                if change.kind != ChangeKind::Import {
                    change.person = self.read(|view| person_behind(view, &change.agent, &change.detail))?;
                }
                done.push(change);
            }
            self.write(|tx| {
                for c in &done {
                    let day = c.day.unwrap_or_else(|| day(c.at, knujia_core::time::zone(c.at)));
                    tx.run("UPDATE changes SET person = ?1, day = ?2, files = ?3, added = ?4, removed = ?5 WHERE id = ?6", (&c.person, day, c.files, c.added, c.removed, c.id))?;
                }
                Ok(())
            })?;
        }
    }

    /// Tells the hub, so that neither a list of projects nor somebody's year opens any of them. Only what is new, and
    /// all of it once after the hub has started.
    fn tell(&self) -> Result<()> {
        let Some((people, id)) = self.listed.get() else { return Ok(()) };
        let mut told = self.memory.told.lock();
        let turn = people.turns.load(Ordering::Relaxed);
        let begins: Option<ChangeId> = people.read(|db| Ok(db.query_row("SELECT since FROM projects WHERE id = ?1", (id,), |row| row.get(0))?))?;
        let after = told.filter(|(_, of)| *of == turn).map_or(ChangeId(0), |(to, _)| to);
        let (head, since, rows, says) = self.read(|view| {
            let since: Option<i64> = view.value("SELECT min(day) FROM changes WHERE id > ?1", (after,))?.flatten();
            let sql = "SELECT person, day, count(*), sum(added), sum(removed), sum(id > ?2), sum(iif(id > ?2, added, 0)), sum(iif(id > ?2, removed, 0))
                       FROM changes WHERE day >= ?1 AND files IS NOT NULL AND person IS NOT NULL AND kind <> 'start' GROUP BY person, day";
            let rows: Vec<(String, i64, i64, i64, i64, i64, i64, i64)> = view.rows(sql, (since, begins.unwrap_or(ChangeId(i64::MAX))))?;
            // One that has landed this moment may still have to be counted.
            let head = view.value("SELECT ifnull((SELECT min(id) - 1 FROM changes WHERE files IS NULL), max(id)) FROM changes", ())?.unwrap_or(after);
            Ok((head, since, rows, about::says(view)?))
        })?;
        let Some(since) = since else { return Ok(()) };
        people.write(|db| {
            if people.turns.load(Ordering::Relaxed) != turn {
                // An owner has just changed what is public. The next round comes in a minute.
                return Ok(());
            }
            db.execute("UPDATE projects SET says = ?2 WHERE id = ?1 AND says <> ?2", (id, says))?;
            db.execute("DELETE FROM days WHERE project = ?1 AND day >= ?2", (id, since))?;
            let mut add = db.prepare_cached(
                "INSERT INTO days (project, person, day, changes, added, removed, open_changes, open_added, open_removed)
                 SELECT ?1, name, ?3, ?4, ?5, ?6, ?7, ?8, ?9 FROM people WHERE name = ?2",
            )?;
            rows.iter().try_for_each(|(person, day, n, added, removed, open, open_added, open_removed)| {
                add.execute((id, person, day, n, added, removed, open, open_added, open_removed)).map(drop)
            })?;
            *told = Some((head, turn));
            Ok(())
        })
    }
}
