//! How fast it goes: everything that has landed lately, one square for each.

use super::{Faces, HOUR, Mood, taken_back, title_and_say};
use crate::project::{Project, View};
use knujia_core::Result;
use knujia_core::ids::ChangeId;
use knujia_core::time::Millis;
use serde_json::{Map, Value};
use std::collections::HashSet;

const DAY: Millis = 24 * HOUR;
/// With fewer than this in a day, one sees more of them.
const BUSY: usize = 10;

#[derive(Debug, PartialEq)]
pub struct Pace {
    /// How long a column takes: an hour, or a day where it goes slower.
    pub each: Millis,
    /// When the first one begins, on the clock of whoever looks.
    pub begins: Millis,
    /// Whoever joined first stands at the bottom of each.
    pub columns: Vec<Vec<Square>>,
    /// How many lines all of them added and removed, as far as they are counted.
    pub lines: (i64, i64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Square {
    pub id: ChangeId,
    pub title: String,
    pub agent: String,
    /// As in a `Face`.
    pub n: Option<u32>,
    pub at: Millis,
    pub added: i64,
    pub removed: i64,
}

impl Pace {
    pub fn count(&self) -> usize {
        self.columns.iter().map(Vec::len).sum()
    }
}

impl Project {
    /// The last 24 hours, or if little happened the last 30 days, or as many as there were. `zone` is how far the clock of
    /// whoever looks is ahead of the one in Greenwich.
    pub fn pace(&self, now: Millis, zone: Millis) -> Result<Pace> {
        self.read(|view| {
            let gone = taken_back(view)?;
            let since = |each: Millis, columns: i64| ((now + zone).div_euclid(each) - columns + 1) * each;
            let mut recent = 0;
            by_at(view, Some(since(HOUR, 24) - zone), &gone, if gone.is_empty() { BUSY as i64 } else { 32 }, |_, _| {
                recent += 1;
                recent < BUSY
            })?;
            let (each, columns) = if recent >= BUSY {
                (HOUR, 24)
            } else {
                let mut first = None;
                by_at(view, None, &gone, if gone.is_empty() { 1 } else { 16 }, |_, at| {
                    first = Some(at);
                    false
                })?;
                let days = first.map_or(0, |at| (now + zone).div_euclid(DAY) - (at + zone).div_euclid(DAY) + 1);
                (DAY, days.clamp(7, 30))
            };
            let begins = since(each, columns);
            let mut pace = Pace { each, begins, columns: vec![vec![]; columns as usize], lines: (0, 0) };
            let people = Faces::read(view)?;
            let sql = "SELECT id, at, agent, people, summary, ifnull(added, 0), ifnull(removed, 0), detail
                       FROM changes INDEXED BY changes_at
                       WHERE at BETWEEN ?1 AND ?2 AND kind <> 'start'";
            for (id, at, agent, words, summary, added, removed, raw_detail) in
                view.rows::<(ChangeId, Millis, String, String, String, i64, i64, String)>(sql, (begins - zone, now))?
            {
                if !gone.contains(&id) {
                    let title = title_and_say(if words.is_empty() { &summary } else { &words }).0.into();
                    pace.lines = (pace.lines.0 + added, pace.lines.1 + removed);
                    let n = if raw_detail == "{}" {
                        people.face(&agent, Mood::Landed).n
                    } else {
                        let detail: Map<String, Value> = serde_json::from_str(&raw_detail)?;
                        people.author(&agent, &detail, Mood::Landed).n
                    };
                    pace.columns[((at + zone - begins) / each) as usize].push(Square { id, title, agent, n, at, added, removed });
                }
            }
            for column in &mut pace.columns {
                column.sort_by(|a, b| (a.n, &a.agent, a.id).cmp(&(b.n, &b.agent, b.id)));
            }
            Ok(pace)
        })
    }
}

/// Steps through non-start changes still on trunk in `(at, id)` order from `from` (or the beginning),
/// stopping once `keep_going` returns `false`.
fn by_at(view: &View, from: Option<Millis>, gone: &HashSet<ChangeId>, first_limit: i64, mut keep_going: impl FnMut(ChangeId, Millis) -> bool) -> Result<()> {
    let mut after: Option<(Millis, ChangeId)> = None;
    let mut limit = first_limit;
    loop {
        let batch: Vec<(ChangeId, Millis)> = match (after, from) {
            (Some((at, id)), _) => view.rows(
                "SELECT id, at FROM changes INDEXED BY changes_at WHERE (at, id) > (?1, ?2) AND kind <> 'start' ORDER BY at, id LIMIT ?3",
                (at, id, limit),
            )?,
            (None, Some(from)) => view.rows(
                "SELECT id, at FROM changes INDEXED BY changes_at WHERE at >= ?1 AND kind <> 'start' ORDER BY at, id LIMIT ?2",
                (from, limit),
            )?,
            (None, None) => view.rows(
                "SELECT id, at FROM changes INDEXED BY changes_at WHERE kind <> 'start' ORDER BY at, id LIMIT ?1",
                (limit,),
            )?,
        };
        for &(id, at) in &batch {
            if !gone.contains(&id) && !keep_going(id, at) {
                return Ok(());
            }
        }
        if batch.len() < limit as usize {
            return Ok(());
        }
        let Some(&(id, at)) = batch.last() else { return Ok(()) };
        after = Some((at, id));
        limit = (limit * 2).min(256);
    }
}
