//! How fast it goes: everything that has landed lately, one square for each.

use super::{Faces, HOUR, Mood, landed, title_and_say};
use crate::project::Project;
use crate::rows::Json;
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
            let all = landed(view)?;
            let since = |each: Millis, columns: i64| ((now + zone).div_euclid(each) - columns + 1) * each;
            let is_busy = all.iter().filter(|(_, at, ..)| at + zone >= since(HOUR, 24)).count() >= BUSY;
            let days = all.iter().map(|(_, at, ..)| (now + zone).div_euclid(DAY) - (at + zone).div_euclid(DAY) + 1).max().unwrap_or(0);
            let (each, columns) = if is_busy { (HOUR, 24) } else { (DAY, days.clamp(7, 30)) };
            let begins = since(each, columns);
            let here: HashSet<ChangeId> = all.iter().filter(|(_, at, ..)| (begins..=now + zone).contains(&(at + zone))).map(|(id, ..)| *id).collect();
            let people = Faces::read(view)?;
            let mut pace = Pace { each, begins, columns: vec![vec![]; columns as usize], lines: (0, 0) };
            let first = here.iter().min().copied().unwrap_or(ChangeId(i64::MAX));
            let sql = "SELECT id, at, agent, people, summary, ifnull(added, 0), ifnull(removed, 0), detail FROM changes WHERE id >= ?1 ORDER BY id";
            for (id, at, agent, words, summary, added, removed, Json(detail)) in view.rows::<(ChangeId, Millis, String, String, String, i64, i64, Json<Map<String, Value>>)>(sql, (first,))? {
                if here.contains(&id) {
                    let title = title_and_say(if words.is_empty() { &summary } else { &words }).0.into();
                    pace.lines = (pace.lines.0 + added, pace.lines.1 + removed);
                    let n = people.author(&agent, &detail, Mood::Landed).n;
                    pace.columns[((at + zone - begins) / each) as usize].push(Square { id, title, agent, n, at, added, removed });
                }
            }
            for column in &mut pace.columns {
                column.sort_by(|a, b| (a.n, &a.agent).cmp(&(b.n, &b.agent)));
            }
            Ok(pace)
        })
    }
}
