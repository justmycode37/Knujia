//! What everybody can find on this hub: people, public projects, and who likes them. `by` is whoever
//! looks, and what they may not see is as if it didn't exist, in the lists as well as in the numbers.

use crate::counts::Sum;
use crate::hub::Hub;
use crate::outside::outside;
use crate::people::{People, Place, Role};
use crate::project::View;
use crate::rows::Change;
use crate::view::{Face, Faces, Landed, change};
use knujia_core::{Result, err};
use knujia_core::ids::ChangeId;
use knujia_core::reply::short;
use knujia_core::time::{Millis, now};
use rusqlite::{Connection, OptionalExtension, Params, Row, params_from_iter};
use std::collections::HashMap;
use std::fmt::Write;

/// A heart counts as one of the last ones for so long.
const LATELY: Millis = 30 * 24 * 3_600_000;
/// So many projects are on one page.
const MANY: i64 = 60;
/// So many words of a search count.
const WORDS: usize = 8;
/// So many projects one page opens, to look for agents or for what was done on a day.
const OPENED: usize = 8;
/// So many changes of one day are on a page.
const OF_A_DAY: usize = 100;

/// A project in a list.
#[derive(Clone, Debug)]
pub struct Listed {
    pub place: Place,
    /// What it is, in its own words.
    pub says: String,
    pub hearts: usize,
    /// Whoever looks likes it.
    pub is_liked: bool,
}

#[derive(Debug)]
pub struct Profile {
    pub name: String,
    pub since: Millis,
    /// Every day on which they and their agents landed something, the oldest first.
    pub days: Vec<(i64, Sum)>,
    /// What they are in, with what they have contributed to it.
    pub projects: Vec<(Listed, Sum)>,
    /// Those with the most changes first.
    pub agents: Vec<(Face, i64)>,
    pub likes: Vec<Listed>,
}

/// What somebody and their agents landed on one day.
pub type Day = Vec<(Place, Vec<(Landed, Option<(i64, i64)>)>)>;

const LISTED_ANON: &str = "SELECT p.id, p.owner, p.name, p.since, p.file, 0 AS own, p.says, p.hearts, 0
   FROM projects p WHERE p.gone IS NULL AND p.since IS NOT NULL";
const LISTED_BY: &str = "SELECT p.id, p.owner, p.name, p.since, p.file,
     m.person IS NOT NULL AS own, p.says, p.hearts,
     EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
   FROM projects p
   LEFT JOIN members m ON m.project = p.id AND m.person = ?1
   WHERE p.gone IS NULL AND (p.since IS NOT NULL OR m.person IS NOT NULL)";

const LIKES_ANON: &str = "SELECT p.id, p.owner, p.name, p.since, p.file, 0, p.says, p.hearts, 0
   FROM hearts h
   JOIN projects p ON p.id = h.project
   WHERE h.person = ?1 AND p.gone IS NULL AND p.since IS NOT NULL
   ORDER BY p.hearts DESC, p.id DESC LIMIT ?2";
const LIKES_SELF: &str = "SELECT p.id, p.owner, p.name, p.since, p.file,
     m.person IS NOT NULL, p.says, p.hearts, 1
   FROM hearts h
   JOIN projects p ON p.id = h.project
   LEFT JOIN members m ON m.project = p.id AND m.person = ?1
   WHERE h.person = ?1 AND p.gone IS NULL AND (p.since IS NOT NULL OR m.person IS NOT NULL)
   ORDER BY p.hearts DESC, p.id DESC LIMIT ?2";
const LIKES_BY: &str = "SELECT p.id, p.owner, p.name, p.since, p.file,
     m.person IS NOT NULL, p.says, p.hearts,
     EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
   FROM hearts h
   JOIN projects p ON p.id = h.project
   LEFT JOIN members m ON m.project = p.id AND m.person = ?1
   WHERE h.person = ?2 AND p.gone IS NULL AND (p.since IS NOT NULL OR m.person IS NOT NULL)
   ORDER BY p.hearts DESC, p.id DESC LIMIT ?3";

fn listed_row(row: &Row<'_>, by: Option<&str>) -> rusqlite::Result<Listed> {
    let owner: String = row.get(1)?;
    let role = match row.get(5)? {
        false => Role::Outside,
        true if by == Some(&*owner) => Role::Owner,
        true => Role::Team,
    };
    let place = Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, unsure: false, gone: None, file: row.get(4)? };
    Ok(Listed { place, says: row.get(6)?, hearts: row.get::<_, i64>(7)? as usize, is_liked: row.get(8)? })
}

/// The first two parameters are who looks, and one more.
fn listed(db: &Connection, rest: &str, by: Option<&str>, params: impl Params) -> Result<Vec<Listed>> {
    let base = if by.is_some() { LISTED_BY } else { LISTED_ANON };
    let mut all = db.prepare_cached(&format!("{base} {rest}"))?;
    let rows = all.query_map(params, |row| listed_row(row, by))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn likes_of(db: &Connection, name: &str, by: Option<&str>) -> Result<Vec<Listed>> {
    match by {
        None => {
            let mut stmt = db.prepare_cached(LIKES_ANON)?;
            let rows = stmt.query_map((name, MANY), |row| listed_row(row, None))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }
        Some(viewer) if viewer == name => {
            let mut stmt = db.prepare_cached(LIKES_SELF)?;
            let rows = stmt.query_map((viewer, MANY), |row| listed_row(row, by))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }
        Some(viewer) => {
            let mut stmt = db.prepare_cached(LIKES_BY)?;
            let rows = stmt.query_map((viewer, name, MANY), |row| listed_row(row, by))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }
    }
}

const EXPLORE_RECENT_ANON: &str = "WITH recent AS (
       SELECT project, count(*) AS n
       FROM hearts INDEXED BY hearts_at
       WHERE at > ?1
       GROUP BY project
     )
     SELECT p.id, p.owner, p.name, p.since, p.file, 0, p.says, p.hearts, 0
     FROM recent r
     JOIN projects p ON p.id = r.project
     WHERE p.since IS NOT NULL AND p.gone IS NULL
     ORDER BY r.n DESC, p.hearts DESC, p.id DESC
     LIMIT ?2";

const EXPLORE_TOP_ANON: &str = "SELECT p.id, p.owner, p.name, p.since, p.file, 0, p.says, p.hearts, 0
     FROM projects p
     WHERE p.since IS NOT NULL AND p.gone IS NULL
     ORDER BY p.hearts DESC, p.id DESC
     LIMIT ?1";

const EXPLORE_RECENT_BY: &str = "WITH recent AS (
       SELECT project, count(*) AS n
       FROM hearts INDEXED BY hearts_at
       WHERE at > ?2
       GROUP BY project
     )
     SELECT p.id, p.owner, p.name, p.since, p.file,
            EXISTS (SELECT 1 FROM members WHERE project = p.id AND person = ?1),
            p.says, p.hearts,
            EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
     FROM recent r
     JOIN projects p ON p.id = r.project
     WHERE p.since IS NOT NULL AND p.gone IS NULL
     ORDER BY r.n DESC, p.hearts DESC, p.id DESC
     LIMIT ?3";

const EXPLORE_TOP_BY: &str = "SELECT p.id, p.owner, p.name, p.since, p.file,
       EXISTS (SELECT 1 FROM members WHERE project = p.id AND person = ?1),
       p.says, p.hearts,
       EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
     FROM projects p
     WHERE p.since IS NOT NULL AND p.gone IS NULL
     ORDER BY p.hearts DESC, p.id DESC
     LIMIT ?2";

fn explore_browse_read(
    db: &Connection,
    recent_sql: &str,
    recent_params: impl Params,
    top_sql: &str,
    top_params: impl Params,
    by: Option<&str>,
) -> Result<Vec<Listed>> {
    let mut out = Vec::with_capacity(MANY as usize);
    let mut seen = [0i64; MANY as usize];
    let mut seen_len = 0usize;
    {
        let mut stmt = db.prepare_cached(recent_sql)?;
        let mut rows = stmt.query(recent_params)?;
        while let Some(row) = rows.next()? {
            let item = listed_row(row, by)?;
            seen[seen_len] = item.place.id;
            seen_len += 1;
            out.push(item);
        }
    }
    if (out.len() as i64) < MANY {
        let mut stmt = db.prepare_cached(top_sql)?;
        let mut rows = stmt.query(top_params)?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if seen[..seen_len].contains(&id) {
                continue;
            }
            out.push(listed_row(row, by)?);
            if out.len() as i64 == MANY {
                break;
            }
        }
    }
    Ok(out)
}

/// Builds the CTE-backed search query and parameter list. Words have no spaces, so plain terms can match
/// `says`, `name`, or `owner` directly with ASCII case-insensitive `LIKE` instead of concatenating and lowercasing.
fn explore_search_query(by: Option<&str>, cutoff: Millis, words: &[String]) -> (String, Vec<rusqlite::types::Value>) {
    let mut sql = String::from(
        "WITH recent AS (
           SELECT project, count(*) AS n
           FROM hearts INDEXED BY hearts_at
           WHERE at > ?",
    );
    let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(3 + words.len());
    let first_word = if let Some(viewer) = by {
        params.push(viewer.to_owned().into());
        params.push(cutoff.into());
        params.push(MANY.into());
        sql.push_str(
            "2
           GROUP BY project
         )
         SELECT p.id, p.owner, p.name, p.since, p.file,
                EXISTS (SELECT 1 FROM members WHERE project = p.id AND person = ?1),
                p.says, p.hearts,
                EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
         FROM projects p NOT INDEXED
         LEFT JOIN recent r ON r.project = p.id
         WHERE p.since IS NOT NULL AND p.gone IS NULL",
        );
        4
    } else {
        params.push(cutoff.into());
        params.push(MANY.into());
        sql.push_str(
            "1
           GROUP BY project
         )
         SELECT p.id, p.owner, p.name, p.since, p.file, 0, p.says, p.hearts, 0
         FROM projects p NOT INDEXED
         LEFT JOIN recent r ON r.project = p.id
         WHERE p.since IS NOT NULL AND p.gone IS NULL",
        );
        3
    };
    for (i, word) in words.iter().enumerate() {
        let p = first_word + i;
        if word.contains(['%', '_', '\0']) {
            let _ = write!(sql, " AND instr(lower(p.owner || '/' || p.name || ' ' || p.says), ?{p}) > 0");
            params.push(word.clone().into());
        } else if word.contains('/') {
            let _ = write!(sql, " AND (p.says LIKE ?{p} OR (p.owner || '/' || p.name) LIKE ?{p})");
            params.push(format!("%{word}%").into());
        } else {
            let _ = write!(sql, " AND (p.says LIKE ?{p} OR p.name LIKE ?{p} OR p.owner LIKE ?{p})");
            params.push(format!("%{word}%").into());
        }
    }
    let limit = if by.is_some() { 3 } else { 2 };
    let _ = write!(sql, " ORDER BY coalesce(r.n, 0) DESC, p.hearts DESC, p.id DESC LIMIT ?{limit}");
    (sql, params)
}

impl People {
    /// Public projects, those that got the most hearts lately first. Every word of `search` has to be in the name, in
    /// what the project says about itself, or in the name of whose it is.
    pub fn explore(&self, by: Option<&str>, search: &str) -> Result<Vec<Listed>> {
        let mut words: Vec<String> = search.split_whitespace().take(WORDS).map(|word| word.trim_start_matches('@').to_lowercase()).collect();
        words.retain(|word| !word.is_empty());
        let cutoff = now() - LATELY;
        if words.is_empty() {
            return self.read(|db| match by {
                None => explore_browse_read(db, EXPLORE_RECENT_ANON, (cutoff, MANY), EXPLORE_TOP_ANON, (MANY,), None),
                Some(viewer) => explore_browse_read(db, EXPLORE_RECENT_BY, (viewer, cutoff, MANY), EXPLORE_TOP_BY, (viewer, MANY), by),
            });
        }
        // Check longer, more selective terms first so non-matching rows reject on the first predicate.
        words.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        words.dedup();
        let (sql, params) = explore_search_query(by, cutoff, &words);
        self.read(|db| {
            let mut stmt = db.prepare_cached(&sql)?;
            let rows = stmt.query_map(params_from_iter(params), |row| listed_row(row, by))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The same about a single one.
    pub fn one(&self, place: &Place, by: Option<&str>) -> Result<Listed> {
        let found = self.read(|db| listed(db, "AND p.id = ?2", by, (by, place.id)))?.pop();
        found.ok_or_else(|| err!("not_found", "It isn't there any more.").status(404))
    }

    /// Somebody likes a project that they have found, or doesn't any more.
    pub fn like(&self, place: &Place, person: &str, likes: bool) -> Result<()> {
        self.write(|db| {
            if likes {
                db.execute("INSERT OR IGNORE INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (place.id, person, now()))?;
            } else {
                db.execute("DELETE FROM hearts WHERE project = ?1 AND person = ?2", (place.id, person))?;
            }
            Ok(())
        })
    }
}

impl Hub {
    /// A stranger doesn't hear who is here, only who shows something, and gets both answers equally fast.
    pub fn profile(&self, name: &str, by: Option<&str>) -> Result<Profile> {
        let (at, projects, likes) = self.people.read(|db| {
            let sql = "SELECT at FROM people WHERE name = ?1
                       AND (?2 IS NOT NULL OR EXISTS (SELECT 1 FROM members m JOIN projects p ON p.id = m.project WHERE m.person = ?1 AND p.since IS NOT NULL AND p.gone IS NULL))";
            let at: Option<Millis> = db.query_row(sql, (name, by), |row| row.get(0)).optional()?;
            let at = at.ok_or_else(|| err!("not_found", "Nobody here is called {}.", short(name, 40)).status(404))?;
            let projects = listed(db, "AND p.id IN (SELECT project FROM members WHERE person = ?2) ORDER BY p.id DESC", by, (by, name))?;
            let likes = likes_of(db, name, by)?;
            Ok((at, projects, likes))
        })?;
        let (days, sums) = self.people.contributed(name, by)?;
        let mut projects: Vec<(Listed, Sum)> = projects.into_iter().map(|p| { let sum = sums.get(&p.place.id).copied().unwrap_or_default(); (p, sum) }).collect();
        projects.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.changes));
        projects.truncate(MANY as usize);
        let mut agents: HashMap<String, (Face, i64)> = HashMap::new();
        for (p, _) in projects.iter().filter(|(_, sum)| sum.changes > 0).take(OPENED) {
            // One that is damaged doesn't hide the others.
            let Ok(here) = self.reach(&p.place).and_then(|project| project.read(|view| agents_of(view, name, p.place.begins()))) else { continue };
            for (face, n) in here {
                agents.entry(face.name.clone()).or_insert((face, 0)).1 += n;
            }
        }
        let mut agents: Vec<_> = agents.into_values().collect();
        agents.sort_by(|(a, m), (b, n)| (n, &a.name).cmp(&(m, &b.name)));
        Ok(Profile { name: name.into(), since: at, days, projects, agents, likes })
    }

    /// Of a day with very much on it only the beginning.
    pub fn day(&self, person: &str, day: i64, by: Option<&str>) -> Result<Day> {
        let places = self.people.read(|db| {
            listed(db, "AND p.id IN (SELECT project FROM days WHERE person = ?2 AND day = ?3)
                 AND (SELECT iif(own, changes, open_changes) FROM days WHERE project = p.id AND person = ?2 AND day = ?3) > 0 ORDER BY p.id DESC LIMIT ?4", by, (by, person, day, OPENED as i64))
        })?;
        let (mut all, mut left) = (vec![], OF_A_DAY);
        for Listed { place, .. } in places {
            let made = self.reach(&place).and_then(|project| {
                project.read(|view| {
                    let people = Faces::read(view)?;
                    let changes = view.all("WHERE day = ?1 AND person = ?2 AND id > ifnull(?3, 0) AND kind <> 'start' ORDER BY id DESC LIMIT ?4", (day, person, place.begins(), left as i64))?;
                    let known = |c: Change| match place.begins() {
                        Some(begins) => outside(view, c, begins),
                        None => Ok(c),
                    };
                    changes.into_iter().map(|c| known(c).map(|c| (change(&people, &c), c.added.zip(c.removed)))).collect::<Result<Vec<_>>>()
                })
            });
            let made = made.unwrap_or_default();
            left -= made.len();
            all.push((place, made));
        }
        all.retain(|(_, made)| !made.is_empty());
        Ok(all)
    }
}

/// The agents that somebody has in a project, and how much each has landed.
fn agents_of(view: &View, person: &str, begins: Option<ChangeId>) -> Result<Vec<(Face, i64)>> {
    let people = Faces::read(view)?;
    let sums = view.contributed(0, begins)?;
    Ok(sums.into_iter().filter(|(who, _)| who.person.as_deref() == Some(person) && who.name != person).map(|(who, sum)| (people.face(&who.name, crate::view::Mood::Waiting), sum.changes)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gone::{OLD_PROJECTS_SQL, WEEK};
    use crate::people::{add_person, explain_plan, put_in};
    use crate::rows::ChangeKind;
    use crate::team::Newcomer;
    use knujia_core::objects::{Draft, FileRef, Kind};
    use std::hint::black_box;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// Verbatim original `LISTED` SQL used as the differential oracle.
    const REF_LISTED: &str = "SELECT p.id, p.owner, p.name, p.since, p.file, EXISTS (SELECT 1 FROM members WHERE project = p.id AND person = ?1) AS own,
         p.says, (SELECT count(*) FROM hearts WHERE project = p.id) AS hearts, EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
       FROM projects p WHERE p.gone IS NULL AND (p.since IS NOT NULL OR own)";

    fn ref_listed(db: &Connection, rest: &str, by: Option<&str>, params: impl Params) -> Vec<Listed> {
        let mut all = db.prepare(&format!("{REF_LISTED} {rest}")).unwrap();
        all.query_map(params, |row| {
            let owner: String = row.get(1)?;
            let role = match row.get(5)? {
                false => Role::Outside,
                true if by == Some(&*owner) => Role::Owner,
                true => Role::Team,
            };
            let place = Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, unsure: false, gone: None, file: row.get(4)? };
            Ok(Listed { place, says: row.get(6)?, hearts: row.get::<_, i64>(7)? as usize, is_liked: row.get(8)? })
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    }

    fn ref_explore(people: &People, by: Option<&str>, search: &str) -> Vec<Listed> {
        let words: Vec<String> = search.split_whitespace().take(WORDS).map(|word| word.trim_start_matches('@').to_lowercase()).collect();
        let words = serde_json::to_string(&words).unwrap();
        let order = "AND p.since IS NOT NULL AND NOT EXISTS (SELECT 1 FROM json_each(?4) WHERE instr(lower(p.owner || '/' || p.name || ' ' || p.says), value) = 0) ORDER BY (SELECT count(*) FROM hearts WHERE project = p.id AND at > ?2) DESC, hearts DESC, p.id DESC LIMIT ?3";
        people.read(|db| Ok(ref_listed(db, order, by, (by, now() - LATELY, MANY, words)))).unwrap()
    }

    fn ref_one(people: &People, id: i64, by: Option<&str>) -> Option<Listed> {
        people.read(|db| Ok(ref_listed(db, "AND p.id = ?2", by, (by, id)).pop())).unwrap()
    }

    fn ref_profile_projects(people: &People, name: &str, by: Option<&str>) -> Vec<Listed> {
        people.read(|db| Ok(ref_listed(db, "AND p.id IN (SELECT project FROM members WHERE person = ?2) ORDER BY p.id DESC", by, (by, name)))).unwrap()
    }

    fn ref_profile_likes(people: &People, name: &str, by: Option<&str>) -> Vec<Listed> {
        people.read(|db| Ok(ref_listed(db, "AND p.id IN (SELECT project FROM hearts WHERE person = ?2) ORDER BY hearts DESC, p.id DESC LIMIT ?3", by, (by, name, MANY)))).unwrap()
    }

    fn ref_day_places(people: &People, person: &str, day: i64, by: Option<&str>) -> Vec<Listed> {
        let rest = "AND p.id IN (SELECT project FROM days WHERE person = ?2 AND day = ?3)
             AND (SELECT iif(own, changes, open_changes) FROM days WHERE project = p.id AND person = ?2 AND day = ?3) > 0 ORDER BY p.id DESC LIMIT ?4";
        people.read(|db| Ok(ref_listed(db, rest, by, (by, person, day, OPENED as i64)))).unwrap()
    }

    fn ref_old_projects(people: &People, cutoff: Millis) -> Vec<(i64, String, String, String)> {
        people
            .read(|db| {
                let mut stmt = db.prepare("SELECT id, owner, name, file FROM projects WHERE gone <= ?1")?;
                Ok(stmt.query_map((cutoff,), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    fn old_projects(people: &People, cutoff: Millis) -> Vec<(i64, String, String, String)> {
        people
            .read(|db| {
                let mut stmt = db.prepare_cached(OLD_PROJECTS_SQL)?;
                Ok(stmt.query_map((cutoff,), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    type ListedKey = (i64, String, String, Option<ChangeId>, Role, bool, Option<Millis>, String, String, usize, bool);

    fn listed_key(item: &Listed) -> ListedKey {
        (
            item.place.id,
            item.place.owner.clone(),
            item.place.name.clone(),
            item.place.since,
            item.place.role,
            item.place.unsure,
            item.place.gone,
            item.place.file.clone(),
            item.says.clone(),
            item.hearts,
            item.is_liked,
        )
    }

    fn assert_listed_eq(actual: &[Listed], expected: &[Listed], ctx: &str) {
        let a: Vec<_> = actual.iter().map(listed_key).collect();
        let e: Vec<_> = expected.iter().map(listed_key).collect();
        assert_eq!(a, e, "{ctx}");
    }

    fn open_people(dir: &Path) -> People {
        People::open_or_mend(&dir.join("hub.db"), &dir.join("copy.db")).unwrap()
    }

    fn place_stub(id: i64, owner: &str, name: &str) -> Place {
        Place { id, owner: owner.into(), name: name.into(), since: Some(ChangeId(1)), role: Role::Owner, unsure: false, gone: None, file: format!("{owner}-{name}") }
    }

    fn median_ns(runs: usize, max_iters: usize, mut f: impl FnMut()) -> (f64, usize) {
        let mut iters = 1usize;
        loop {
            let t = Instant::now();
            for _ in 0..iters {
                f();
            }
            if t.elapsed() >= Duration::from_millis(20) || iters >= max_iters {
                break;
            }
            iters = (iters * 4).min(max_iters);
        }
        let mut samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            let t = Instant::now();
            for _ in 0..iters {
                f();
            }
            samples.push(t.elapsed().as_nanos() as f64 / iters as f64);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        (samples[runs / 2], iters)
    }

    /// Seeds a 10,000-project hub (8,000 public + 1,990 private + 10 gone, 50,000 historical hearts +
    /// 100 recent hearts across 15 projects) for release benchmarks and query-plan inspection.
    fn seed_10k_projects_hub(dir: &Path) -> (People, Place) {
        let people = open_people(dir);
        let base_at = now();
        let old_heart_at = base_at - 2 * LATELY;
        let recent_heart_at = base_at - 10_000;
        let expired_gone_at = base_at - 2 * WEEK;
        let fresh_gone_at = base_at - 1_000;

        let person_name = |idx: usize| match idx {
            0 => "pat".to_string(),
            1 => "ben".to_string(),
            2 => "eve".to_string(),
            _ => format!("u{idx:03}"),
        };
        let names: Vec<String> = (0..500).map(person_name).collect();

        people
            .write(|db| {
                let mut ins_person = db.prepare("INSERT INTO people (name, at) VALUES (?1, ?2)")?;
                for (i, name) in names.iter().enumerate() {
                    ins_person.execute((name, base_at + i as i64))?;
                }

                let mut ins_project = db.prepare("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
                let mut ins_member = db.prepare("INSERT OR IGNORE INTO members (project, person, at) VALUES (?1, ?2, ?3)")?;
                let mut ins_heart = db.prepare("INSERT INTO hearts (project, person, at) VALUES (?1, ?2, ?3)")?;

                for id in 1i64..=10_000 {
                    let owner = &names[(id as usize) % names.len()];
                    let pname = format!("p{id:05}");
                    let file = format!("f{id:05}");
                    let (since, gone) = if id <= 8_000 {
                        (Some(1i64), None)
                    } else if id <= 9_990 {
                        (None, None)
                    } else if id <= 9_995 {
                        (Some(1i64), Some(expired_gone_at))
                    } else {
                        (Some(1i64), Some(fresh_gone_at))
                    };
                    let says = if id == 10 || id == 5_001 || (id <= 8_000 && id % 200 == 7) || (8_001..=8_005).contains(&id) || id == 9_991 || id == 9_992 {
                        format!("Fast Rust hub workspace number {id}")
                    } else if id % 20 == 3 {
                        format!("Rust tool library {id}")
                    } else if id % 20 == 5 {
                        format!("Hub sync service {id}")
                    } else {
                        format!("Agent project workspace {id}")
                    };
                    ins_project.execute((id, owner, &pname, since, &file, base_at + id, &says, gone))?;
                    ins_member.execute((id, owner, base_at + id))?;
                    if matches!(id, 1 | 10 | 20 | 5_001 | 5_002 | 8_001) {
                        ins_member.execute((id, "pat", base_at + id))?;
                    }
                }

                // 50,000 historical hearts:
                // - 50 * 300 = 15,000 on ids 1..=50 (includes pat = idx 0)
                // - 50 * 100 =  5,000 on ids 51..=100 (includes pat = idx 0 -> 100 liked by pat)
                // - 500 * 20 = 10,000 on ids 101..=600
                // - 4000 * 4 = 16,000 on ids 601..=4600
                // - 1990 * 2 =  3,980 on private ids 8001..=9990
                // - 10 * 2   =     20 on gone ids 9991..=10000
                for id in 1i64..=50 {
                    for (p, name) in names[..300].iter().enumerate() {
                        ins_heart.execute((id, name, old_heart_at + id + p as i64))?;
                    }
                }
                for id in 51i64..=100 {
                    for (p, name) in names[..100].iter().enumerate() {
                        ins_heart.execute((id, name, old_heart_at + id + p as i64))?;
                    }
                }
                for id in 101i64..=600 {
                    for (p, name) in names[1..21].iter().enumerate() {
                        ins_heart.execute((id, name, old_heart_at + id + p as i64))?;
                    }
                }
                for id in 601i64..=4_600 {
                    for (p, name) in names[1..5].iter().enumerate() {
                        ins_heart.execute((id, name, old_heart_at + id + p as i64))?;
                    }
                }
                for id in 8_001i64..=10_000 {
                    for (p, name) in names[1..3].iter().enumerate() {
                        ins_heart.execute((id, name, old_heart_at + id + p as i64))?;
                    }
                }

                // 100 recent hearts across 15 public projects (3 overlapping with top-50 all-time, 12 outside).
                let recent_spec: [(i64, usize); 15] = [
                    (10, 15), (20, 12), (30, 10), (5_001, 10), (5_002, 8),
                    (5_003, 8), (5_004, 7), (5_005, 6), (5_006, 5), (5_007, 5),
                    (5_008, 4), (5_009, 4), (5_010, 3), (5_011, 2), (5_012, 1),
                ];
                for (id, count) in recent_spec {
                    for k in 0..count {
                        ins_heart.execute((id, &names[300 + k], recent_heart_at + k as i64))?;
                    }
                }
                Ok(())
            })
            .unwrap();

        let (public, private, gone, total_hearts, recent_hearts, recent_projects): (i64, i64, i64, i64, i64, i64) = people
            .read(|db| {
                Ok((
                    db.query_row("SELECT count(*) FROM projects WHERE since IS NOT NULL AND gone IS NULL", (), |r| r.get(0))?,
                    db.query_row("SELECT count(*) FROM projects WHERE since IS NULL AND gone IS NULL", (), |r| r.get(0))?,
                    db.query_row("SELECT count(*) FROM projects WHERE gone IS NOT NULL", (), |r| r.get(0))?,
                    db.query_row("SELECT count(*) FROM hearts", (), |r| r.get(0))?,
                    db.query_row("SELECT count(*) FROM hearts WHERE at > ?1", (base_at - LATELY,), |r| r.get(0))?,
                    db.query_row("SELECT count(DISTINCT project) FROM hearts WHERE at > ?1", (base_at - LATELY,), |r| r.get(0))?,
                ))
            })
            .unwrap();
        assert_eq!((public, private, gone, total_hearts, recent_hearts, recent_projects), (8_000, 1_990, 10, 50_100, 100, 15));

        let popular = people.find(&format!("{}/p00001", names[1]), Some("pat")).unwrap();
        (people, popular)
    }

    #[test]
    fn explore_browse_matches_reference_across_recent_counts_ties_and_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let people = open_people(dir.path());
        let now_at = now();
        let old_at = now_at - 2 * LATELY;
        let fresh_at = now_at - 60_000;

        people
            .write(|db| {
                for name in ["alice", "bob", "cara", "dave", "erin", "frank", "grace", "heidi"] {
                    add_person(db, name)?;
                }
                Ok(())
            })
            .unwrap();

        let viewers = [None, Some("alice"), Some("bob"), Some("cara"), Some("heidi")];
        let check_all = |people: &People, label: &str| {
            for by in viewers {
                for search in ["", "   ", "@", "@@ @"] {
                    let got = people.explore(by, search).unwrap();
                    let want = ref_explore(people, by, search);
                    assert_listed_eq(&got, &want, &format!("{label} by={by:?} search={search:?}"));
                }
            }
        };

        // 1. Empty hub.
        check_all(&people, "empty");

        // 2. Fewer than 60 public projects, with 0 recent hearts, plus private and gone projects.
        people
            .write(|db| {
                let owners = ["alice", "bob", "cara"];
                for id in 1i64..=12 {
                    let owner = owners[(id as usize) % owners.len()];
                    db.execute("INSERT INTO projects (id, owner, name, since, file, at, says) VALUES (?1, ?2, ?3, 1, ?4, ?1, ?5)", (id, owner, format!("pub-{id}"), format!("pub-{id}"), format!("Public {id}")))?;
                    put_in(db, id, owner, None)?;
                    if id % 2 == 0 {
                        put_in(db, id, "bob", Some(owner))?;
                    }
                    // Intentional ties in total hearts.
                    let hearts = (id % 4) as usize;
                    for p in ["alice", "bob", "cara", "dave"].iter().take(hearts) {
                        db.execute("INSERT INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (id, p, old_at))?;
                    }
                }
                // Private and gone projects with lots of recent hearts must never leak into explore.
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says) VALUES (200, 'alice', 'priv', NULL, 'priv', 200, 'Secret')", ())?;
                put_in(db, 200, "alice", None)?;
                put_in(db, 200, "bob", Some("alice"))?;
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (201, 'alice', 'gone', 1, 'gone', 201, 'Deleted', ?1)", (now_at,))?;
                put_in(db, 201, "alice", None)?;
                for p in ["alice", "bob", "cara", "dave", "erin"] {
                    db.execute("INSERT INTO hearts (project, person, at) VALUES (200, ?1, ?2)", (p, fresh_at))?;
                    db.execute("INSERT INTO hearts (project, person, at) VALUES (201, ?1, ?2)", (p, fresh_at))?;
                }
                Ok(())
            })
            .unwrap();
        check_all(&people, "under_60_zero_recent");

        // 3. Grow past 60 public projects (100 total) with 15 recent projects overlapping top all-time and ties.
        people
            .write(|db| {
                for id in 13i64..=100 {
                    let owner = if id % 3 == 0 { "alice" } else { "cara" };
                    db.execute("INSERT INTO projects (id, owner, name, since, file, at, says) VALUES (?1, ?2, ?3, 1, ?4, ?1, ?5)", (id, owner, format!("pub-{id}"), format!("pub-{id}"), format!("Public {id}")))?;
                    put_in(db, id, owner, None)?;
                    if id % 5 == 0 {
                        put_in(db, id, "bob", Some(owner))?;
                    }
                    // Give ids 80..=95 high historical hearts (some tied at 4 or 3).
                    if id >= 80 {
                        let n = if id <= 87 { 4 } else { 3 };
                        for p in ["alice", "bob", "cara", "dave"].iter().take(n) {
                            db.execute("INSERT INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (id, p, old_at))?;
                        }
                    }
                }
                // 15 recent projects: overlap with 80..84 (high historical) + 20..29 (low historical) with ties in recent count.
                let recent_ids = [80, 81, 82, 83, 84, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29];
                for (i, id) in recent_ids.iter().enumerate() {
                    let n = if i < 5 { 2 } else { 1 };
                    for p in ["erin", "frank", "grace"].iter().take(n) {
                        db.execute("INSERT OR IGNORE INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (id, p, fresh_at))?;
                    }
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(people.explore(None, "").unwrap().len(), MANY as usize);
        check_all(&people, "100_public_15_recent");

        // 4. Push recent-hearted public projects past 60 (80 recent public projects) so Phase 1 alone fills the page.
        people
            .write(|db| {
                for id in 1i64..=80 {
                    let n = 1 + (id as usize % 3);
                    for p in ["erin", "frank", "grace", "heidi"].iter().take(n) {
                        db.execute("INSERT OR IGNORE INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (id, p, fresh_at))?;
                    }
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(people.explore(None, "").unwrap().len(), MANY as usize);
        check_all(&people, "100_public_80_recent");
    }

    #[test]
    fn explore_search_matches_reference_for_words_edge_cases_and_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let people = open_people(dir.path());
        let now_at = now();
        let old_at = now_at - 2 * LATELY;
        let fresh_at = now_at - 60_000;

        people
            .write(|db| {
                for name in ["ben", "eve", "ida", "pat", "max"] {
                    add_person(db, name)?;
                }
                // Include >60 matching public projects for "common", plus varied owners/names/says/special chars, private & gone.
                for id in 1i64..=90 {
                    let owner = if id % 2 == 0 { "ben" } else { "eve" };
                    let name = if id == 1 { "site".to_string() } else { format!("rust-hub-{id}") };
                    let says = match id {
                        1 => "The Site of BEN with 100% pure_code, path\\slash and a/b über fast Rust hub!".to_string(),
                        2 => "Alpha beta gamma delta epsilon zeta eta theta iota".to_string(),
                        3 => "rust hub agent".to_string(),
                        _ if id <= 75 => format!("Common Rust Hub project {id}"),
                        _ => format!("Other tool {id}"),
                    };
                    let (since, gone) = match id {
                        88 => (None, None),
                        89 => (Some(1), Some(now_at)),
                        _ => (Some(1), None),
                    };
                    db.execute("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (?1, ?2, ?3, ?4, ?5, ?1, ?6, ?7)", (id, owner, &name, since, format!("f{id}"), &says, gone))?;
                    put_in(db, id, owner, None)?;
                    if id % 3 == 0 {
                        put_in(db, id, "pat", Some(owner))?;
                    }
                    if id % 4 == 0 {
                        db.execute("INSERT INTO hearts (project, person, at) VALUES (?1, 'ida', ?2)", (id, old_at))?;
                    }
                    if id % 7 == 0 {
                        db.execute("INSERT INTO hearts (project, person, at) VALUES (?1, 'max', ?2)", (id, fresh_at))?;
                    }
                    if id % 5 == 0 {
                        db.execute("INSERT OR IGNORE INTO hearts (project, person, at) VALUES (?1, 'pat', ?2)", (id, old_at))?;
                    }
                }
                Ok(())
            })
            .unwrap();

        let queries = [
            "rust",
            "rust rust",
            "RUST HUB",
            "hub rust",
            "@ben",
            "@ben rust",
            "ben/rust-hub-2",
            "a/b",
            "path\\slash",
            "common",
            "common @ben",
            "alpha beta gamma delta epsilon zeta eta theta",
            // 9th word ("nomatch") must be ignored because of take(WORDS).
            "alpha beta gamma delta epsilon zeta eta theta nomatch",
            // Leading @ tokens count toward take(WORDS) just like reference.
            "@ @ @ @ @ @ @ @ nomatch",
            "@ rust",
            "100%",
            "pure_code",
            "über",
            "\"'\0",
            "ben\0nope",
            "definitely-no-match-anywhere",
            "other tool",
        ];
        for by in [None, Some("ben"), Some("pat"), Some("ida")] {
            for q in queries {
                let got = people.explore(by, q).unwrap();
                let want = ref_explore(&people, by, q);
                assert_listed_eq(&got, &want, &format!("search={q:?} by={by:?}"));
            }
        }
    }

    #[test]
    fn one_and_like_idempotency_match_reference_for_all_viewers_and_states() {
        let dir = tempfile::tempdir().unwrap();
        let people = open_people(dir.path());
        people
            .write(|db| {
                for name in ["alice", "teammate", "stranger", "other"] {
                    add_person(db, name)?;
                }
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says) VALUES (1, 'alice', 'pub', 1, 'pub', 1, 'Public')", ())?;
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says) VALUES (2, 'alice', 'priv', NULL, 'priv', 2, 'Private')", ())?;
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (3, 'alice', 'gone-pub', 1, 'gone-pub', 3, 'Gone', 100)", ())?;
                db.execute("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (4, 'alice', 'gone-priv', NULL, 'gone-priv', 4, 'GonePriv', 100)", ())?;
                for id in 1..=4 {
                    put_in(db, id, "alice", None)?;
                    put_in(db, id, "teammate", Some("alice"))?;
                }
                Ok(())
            })
            .unwrap();

        let pub_place = place_stub(1, "alice", "pub");
        let priv_place = place_stub(2, "alice", "priv");
        let gone_pub = place_stub(3, "alice", "gone-pub");
        let gone_priv = place_stub(4, "alice", "gone-priv");

        let check_all = |label: &str| {
            for place in [&pub_place, &priv_place, &gone_pub, &gone_priv] {
                for by in [None, Some("alice"), Some("teammate"), Some("stranger")] {
                    let got = people.one(place, by).ok();
                    let want = ref_one(&people, place.id, by);
                    assert_eq!(got.as_ref().map(listed_key), want.as_ref().map(listed_key), "{label} id={} by={by:?}", place.id);
                }
            }
        };

        check_all("initial");

        // Duplicate like(true) must never double-increment.
        people.like(&pub_place, "stranger", true).unwrap();
        people.like(&pub_place, "stranger", true).unwrap();
        people.like(&pub_place, "stranger", true).unwrap();
        assert_eq!(people.one(&pub_place, Some("stranger")).unwrap().hearts, 1);
        assert!(people.one(&pub_place, Some("stranger")).unwrap().is_liked);
        check_all("after_dup_like");

        // Second liker, plus liking a private project.
        people.like(&pub_place, "teammate", true).unwrap();
        people.like(&priv_place, "alice", true).unwrap();
        people.like(&priv_place, "alice", true).unwrap();
        assert_eq!(people.one(&pub_place, None).unwrap().hearts, 2);
        assert_eq!(people.one(&priv_place, Some("alice")).unwrap().hearts, 1);
        assert!(people.one(&priv_place, None).is_err());
        assert!(people.one(&priv_place, Some("stranger")).is_err());
        check_all("after_second_liker");

        // Duplicate like(false) and unliking without having liked must never over-decrement.
        people.like(&pub_place, "other", false).unwrap();
        assert_eq!(people.one(&pub_place, None).unwrap().hearts, 2);
        people.like(&pub_place, "stranger", false).unwrap();
        people.like(&pub_place, "stranger", false).unwrap();
        assert_eq!(people.one(&pub_place, Some("stranger")).unwrap().hearts, 1);
        assert!(!people.one(&pub_place, Some("stranger")).unwrap().is_liked);
        check_all("after_dup_unlike");

        // Multi-row SQL insert and project-wide delete.
        people
            .write(|db| {
                db.execute("INSERT OR IGNORE INTO hearts SELECT 1, name, 10 FROM people", ())?;
                Ok(())
            })
            .unwrap();
        assert_eq!(people.one(&pub_place, None).unwrap().hearts, 4);
        check_all("after_multirow_insert");

        people
            .write(|db| {
                db.execute("DELETE FROM hearts WHERE project = 1", ())?;
                Ok(())
            })
            .unwrap();
        assert_eq!(people.one(&pub_place, None).unwrap().hearts, 0);
        check_all("after_delete_all_hearts");
    }

    #[test]
    fn profile_and_day_match_reference_for_all_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::open(dir.path()).unwrap();
        let people = &hub.people;
        people.write(|db| ["ben", "eve", "ida", "pat"].iter().try_for_each(|n| add_person(db, n))).unwrap();

        for (owner, name, public) in [("ben", "pub", true), ("ben", "priv", false), ("eve", "pub2", true)] {
            let project = hub.begin(owner, name).unwrap();
            let place = people.find(&format!("{owner}/{name}"), Some(owner)).unwrap();
            if name == "priv" {
                people.write(|db| put_in(db, place.id, "pat", Some(owner))).unwrap();
            }
            project.join(&Newcomer { name: Some(format!("{owner}-bot")), model: String::new(), program: String::new(), session: String::new(), owner: owner.into(), person: false }).unwrap();
            for n in 1..=2 {
                project
                    .write(|tx| {
                        let mut draft = Draft::new(&**tx);
                        let file = FileRef { kind: Kind::File, hash: draft.put_blob(format!("# {name}\n\nSummary of {name} {n}\n").as_bytes()) };
                        let tree = draft.apply(tx.head()?.tree, &[("README.md".into(), Some(file))].into())?.tree;
                        tx.put(&tx.pack(draft.new)?)?;
                        tx.add_change(Change { agent: format!("{owner}-bot"), summary: format!("c{n}"), at: 0, ..Change::new(ChangeKind::Land, tree) })
                    })
                    .unwrap();
            }
            if public {
                people.set_public(&place, Some(ChangeId(2))).unwrap();
            }
            project.count(&|| false).unwrap();
        }

        let ben_pub = people.find("ben/pub", Some("ben")).unwrap();
        let ben_priv = people.find("ben/priv", Some("ben")).unwrap();
        let eve_pub = people.find("eve/pub2", Some("eve")).unwrap();
        people.like(&ben_pub, "ben", true).unwrap();
        people.like(&ben_pub, "ida", true).unwrap();
        people.like(&ben_priv, "ben", true).unwrap();
        people.like(&eve_pub, "ben", true).unwrap();

        for by in [None, Some("ben"), Some("pat"), Some("ida")] {
            let prof = hub.profile("ben", by).unwrap();
            let want_likes = ref_profile_likes(people, "ben", by);
            assert_listed_eq(&prof.likes, &want_likes, &format!("profile.likes by={by:?}"));

            let want_projs = ref_profile_projects(people, "ben", by);
            let (_, sums) = people.contributed("ben", by).unwrap();
            let mut expected_projs: Vec<(Listed, Sum)> = want_projs.into_iter().map(|p| { let s = sums.get(&p.place.id).copied().unwrap_or_default(); (p, s) }).collect();
            expected_projs.sort_by_key(|(_, s)| std::cmp::Reverse(s.changes));
            expected_projs.truncate(MANY as usize);
            let got_projs: Vec<_> = prof.projects.iter().map(|(p, s)| (listed_key(p), *s)).collect();
            let exp_projs: Vec<_> = expected_projs.iter().map(|(p, s)| (listed_key(p), *s)).collect();
            assert_eq!(got_projs, exp_projs, "profile.projects by={by:?}");

            let day = hub.day("ben", 0, by).unwrap();
            let want_day_places = ref_day_places(people, "ben", 0, by);
            let got_day_ids: Vec<_> = day.iter().map(|(place, _)| (place.id, place.role)).collect();
            let exp_day_ids: Vec<_> = want_day_places.iter().map(|l| (l.place.id, l.place.role)).collect();
            assert_eq!(got_day_ids, exp_day_ids, "day places by={by:?}");
        }
    }

    #[test]
    fn delete_old_matches_reference_and_keeps_surviving_hearts() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::open(dir.path()).unwrap();
        let people = &hub.people;
        people.write(|db| ["pat", "ben", "eve"].iter().try_for_each(|n| add_person(db, n))).unwrap();
        let now_at = now();

        let p_live = hub.begin("pat", "live").unwrap();
        drop(p_live);
        let p_fresh_gone = hub.begin("pat", "fresh").unwrap();
        drop(p_fresh_gone);
        let p_expired = hub.begin("pat", "expired").unwrap();
        drop(p_expired);
        let p_zero = hub.begin("pat", "zero").unwrap();
        drop(p_zero);

        let live = people.find("pat/live", Some("pat")).unwrap();
        let fresh = people.find("pat/fresh", Some("pat")).unwrap();
        let expired = people.find("pat/expired", Some("pat")).unwrap();
        let zero = people.find("pat/zero", Some("pat")).unwrap();

        for place in [&live, &fresh, &expired, &zero] {
            people.set_public(place, Some(ChangeId(1))).unwrap();
            people.like(place, "ben", true).unwrap();
            people.like(place, "eve", true).unwrap();
        }
        people
            .write(|db| {
                db.execute("UPDATE projects SET gone = ?2 WHERE id = ?1", (fresh.id, now_at - 1_000))?;
                db.execute("UPDATE projects SET gone = ?2 WHERE id = ?1", (expired.id, now_at - 2 * WEEK))?;
                db.execute("UPDATE projects SET gone = 0 WHERE id = ?1", (zero.id,))?;
                Ok(())
            })
            .unwrap();

        let cutoff = now_at - WEEK;
        assert_eq!(old_projects(people, cutoff), ref_old_projects(people, cutoff));
        assert_eq!(old_projects(people, cutoff).len(), 2);

        hub.delete_old().unwrap();

        assert!(people.one(&live, None).is_ok());
        assert_eq!(people.one(&live, None).unwrap().hearts, 2);
        assert!(people.one(&fresh, None).is_err());
        assert!(people.one(&expired, None).is_err());
        assert!(people.one(&zero, None).is_err());
        assert_eq!(old_projects(people, now() - WEEK).len(), 0);
        assert_listed_eq(&people.explore(None, "").unwrap(), &ref_explore(people, None, ""), "explore after delete_old");
    }

    #[test]
    fn random_profile_explore_and_gone_operations_match_reference() {
        const SEED: u64 = 0x5EED_CAFE_1234_5678;
        let mut state = SEED;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let dir = tempfile::tempdir().unwrap();
        let people = open_people(dir.path());
        let now_at = now();
        let names: Vec<String> = (0..16).map(|i| format!("u{i:02}")).collect();
        let vocab = ["rust", "hub", "agent", "fast", "sync", "code", "tool", "site", "test", "core"];

        people
            .write(|db| {
                for (i, name) in names.iter().enumerate() {
                    db.execute("INSERT INTO people (name, at) VALUES (?1, ?2)", (name, i as i64))?;
                }
                for id in 1i64..=120 {
                    let owner = &names[(next_u64() as usize) % names.len()];
                    let since = if next_u64() % 4 != 0 { Some(1i64) } else { None };
                    let gone = match next_u64() % 12 {
                        0 => Some(now_at - 2 * WEEK),
                        1 => Some(now_at - 5_000),
                        _ => None,
                    };
                    let w1 = vocab[(next_u64() as usize) % vocab.len()];
                    let w2 = vocab[(next_u64() as usize) % vocab.len()];
                    let says = format!("{w1} {w2} project {id}");
                    db.execute("INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES (?1, ?2, ?3, ?4, ?5, ?1, ?6, ?7)", (id, owner, format!("p{id}"), since, format!("f{id}"), &says, gone))?;
                    put_in(db, id, owner, None)?;
                    for _ in 0..3 {
                        let m = &names[(next_u64() as usize) % names.len()];
                        put_in(db, id, m, Some(owner))?;
                    }
                    // Seed some days rows for day() checks.
                    let c = (next_u64() % 5) as i64;
                    let oc = if since.is_some() { c / 2 } else { 0 };
                    db.execute("INSERT INTO days (project, person, day, changes, added, removed, open_changes, open_added, open_removed) VALUES (?1, ?2, 42, ?3, 1, 0, ?4, 0, 0)", (id, owner, c, oc))?;
                }
                // Historical and recent hearts.
                for _ in 0..900 {
                    let id = 1 + (next_u64() % 120) as i64;
                    let person = &names[(next_u64() as usize) % names.len()];
                    let at = if next_u64() % 6 == 0 { now_at - 60_000 } else { now_at - 2 * LATELY };
                    db.execute("INSERT OR IGNORE INTO hearts (project, person, at) VALUES (?1, ?2, ?3)", (id, person, at))?;
                }
                Ok(())
            })
            .unwrap();

        // Apply random like/unlike (including duplicates) via People::like.
        for _ in 0..200 {
            let id = 1 + (next_u64() % 120) as i64;
            let person = &names[(next_u64() as usize) % names.len()];
            let likes = next_u64() % 2 == 0;
            people.like(&place_stub(id, "u00", &format!("p{id}")), person, likes).unwrap();
        }

        let viewers = [None, Some(names[0].as_str()), Some(names[1].as_str()), Some(names[15].as_str())];
        let searches = ["", "rust", "rust hub", "@u00", "agent fast", "tool sync code", "no-hit-xyz"];
        for by in viewers {
            for search in searches {
                let got = people.explore(by, search).unwrap();
                let want = ref_explore(&people, by, search);
                assert_listed_eq(&got, &want, &format!("seed={SEED:#x} explore by={by:?} search={search:?}"));
            }
            for id in 1i64..=30 {
                let got = people.one(&place_stub(id, "u00", &format!("p{id}")), by).ok();
                let want = ref_one(&people, id, by);
                assert_eq!(got.as_ref().map(listed_key), want.as_ref().map(listed_key), "seed={SEED:#x} one id={id} by={by:?}");
            }
            let got_likes = people.read(|db| likes_of(db, &names[0], by)).unwrap();
            let want_likes = ref_profile_likes(&people, &names[0], by);
            assert_listed_eq(&got_likes, &want_likes, &format!("seed={SEED:#x} likes by={by:?}"));
        }
        assert_eq!(old_projects(&people, now_at - WEEK), ref_old_projects(&people, now_at - WEEK), "seed={SEED:#x} old_projects");
    }

    #[test]
    fn profile_and_explore_queries_use_indexes_without_heart_count_scans() {
        let dir = tempfile::tempdir().unwrap();
        let people = open_people(dir.path());
        let cutoff_recent = now() - LATELY;
        let search_words = vec!["rust".to_string(), "hub".to_string()];
        let (search_sql_anon, search_params_anon) = explore_search_query(None, cutoff_recent, &search_words);
        let (search_sql_by, search_params_by) = explore_search_query(Some("pat"), cutoff_recent, &search_words);

        people
            .read(|db| {
                let p1_anon = explain_plan(db, EXPLORE_RECENT_ANON, (cutoff_recent, MANY));
                assert!(p1_anon.contains("COVERING INDEX hearts_at"), "p1_anon: {p1_anon}");
                assert!(p1_anon.contains("SEARCH p USING INTEGER PRIMARY KEY"), "p1_anon: {p1_anon}");
                assert!(!p1_anon.contains("SCAN p"), "p1_anon: {p1_anon}");
                assert!(!p1_anon.contains("members"), "p1_anon: {p1_anon}");

                let p2_anon = explain_plan(db, EXPLORE_TOP_ANON, (MANY,));
                assert!(p2_anon.contains("projects_public_rank"), "p2_anon: {p2_anon}");
                assert!(!p2_anon.contains("TEMP B-TREE FOR ORDER BY"), "p2_anon: {p2_anon}");
                assert!(!p2_anon.contains("members"), "p2_anon: {p2_anon}");
                assert!(!p2_anon.contains("hearts"), "p2_anon: {p2_anon}");

                let p1_by = explain_plan(db, EXPLORE_RECENT_BY, ("pat", cutoff_recent, MANY));
                assert!(p1_by.contains("COVERING INDEX hearts_at"), "p1_by: {p1_by}");
                assert!(p1_by.contains("SEARCH p USING INTEGER PRIMARY KEY"), "p1_by: {p1_by}");
                assert!(!p1_by.contains("SCAN p"), "p1_by: {p1_by}");

                let p2_by = explain_plan(db, EXPLORE_TOP_BY, ("pat", MANY));
                assert!(p2_by.contains("projects_public_rank"), "p2_by: {p2_by}");
                assert!(!p2_by.contains("TEMP B-TREE FOR ORDER BY"), "p2_by: {p2_by}");
                assert!(!p2_by.contains("SEARCH hearts USING PRIMARY KEY (project=?)"), "p2_by: {p2_by}");

                let search_anon = explain_plan(db, &search_sql_anon, params_from_iter(search_params_anon));
                assert!(search_anon.contains("COVERING INDEX hearts_at"), "search_anon: {search_anon}");
                assert!(!search_anon.contains("json_each"), "search_anon: {search_anon}");
                assert!(!search_anon.contains("members"), "search_anon: {search_anon}");

                let search_by = explain_plan(db, &search_sql_by, params_from_iter(search_params_by));
                assert!(search_by.contains("COVERING INDEX hearts_at"), "search_by: {search_by}");
                assert!(!search_by.contains("json_each"), "search_by: {search_by}");
                assert!(!search_by.contains("SEARCH hearts USING PRIMARY KEY (project=?)"), "search_by: {search_by}");

                let one_anon = explain_plan(db, &format!("{LISTED_ANON} AND p.id = ?2"), (None::<&str>, 1i64));
                assert!(one_anon.contains("SEARCH p USING INTEGER PRIMARY KEY"), "one_anon: {one_anon}");
                assert!(!one_anon.contains("members"), "one_anon: {one_anon}");
                assert!(!one_anon.contains("hearts"), "one_anon: {one_anon}");

                let one_by = explain_plan(db, &format!("{LISTED_BY} AND p.id = ?2"), (Some("pat"), 1i64));
                assert!(one_by.contains("SEARCH p USING INTEGER PRIMARY KEY"), "one_by: {one_by}");
                assert!(!one_by.contains("SEARCH hearts USING PRIMARY KEY (project=?)"), "one_by: {one_by}");

                let likes_self = explain_plan(db, LIKES_SELF, ("pat", MANY));
                assert!(likes_self.contains("hearts_person"), "likes_self: {likes_self}");
                assert!(likes_self.contains("SEARCH p USING INTEGER PRIMARY KEY"), "likes_self: {likes_self}");
                assert!(!likes_self.contains("SEARCH hearts USING PRIMARY KEY"), "likes_self: {likes_self}");

                let likes_anon = explain_plan(db, LIKES_ANON, ("pat", MANY));
                assert!(likes_anon.contains("hearts_person"), "likes_anon: {likes_anon}");
                assert!(!likes_anon.contains("members"), "likes_anon: {likes_anon}");
                assert!(!likes_anon.contains("SEARCH hearts USING PRIMARY KEY"), "likes_anon: {likes_anon}");

                let day_rest = "AND p.id IN (SELECT project FROM days WHERE person = ?2 AND day = ?3)
                     AND (SELECT iif(own, changes, open_changes) FROM days WHERE project = p.id AND person = ?2 AND day = ?3) > 0 ORDER BY p.id DESC LIMIT ?4";
                let day = explain_plan(db, &format!("{LISTED_BY} {day_rest}"), (Some("pat"), "pat", 0i64, OPENED as i64));
                assert!(day.contains("days_person"), "day: {day}");
                assert!(!day.contains("SEARCH hearts USING PRIMARY KEY (project=?)"), "day: {day}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    #[ignore]
    fn dump_profile_and_gone_query_plans() {
        let dir = tempfile::tempdir().unwrap();
        let (people, popular) = seed_10k_projects_hub(dir.path());
        let cutoff_recent = now() - LATELY;
        let cutoff_gone = now() - WEEK;
        let search_words = vec!["rust".to_string(), "hub".to_string()];
        let (search_sql_anon, search_params_anon) = explore_search_query(None, cutoff_recent, &search_words);
        let queries: Vec<(&str, String)> = people
            .read(|db| {
                Ok(vec![
                    ("explore_browse_phase1_anon", explain_plan(db, EXPLORE_RECENT_ANON, (cutoff_recent, MANY))),
                    ("explore_browse_phase2_anon", explain_plan(db, EXPLORE_TOP_ANON, (MANY,))),
                    ("explore_browse_phase1_member", explain_plan(db, EXPLORE_RECENT_BY, ("pat", cutoff_recent, MANY))),
                    ("explore_browse_phase2_member", explain_plan(db, EXPLORE_TOP_BY, ("pat", MANY))),
                    ("explore_search_2_words", explain_plan(db, &search_sql_anon, params_from_iter(search_params_anon))),
                    ("one_member", explain_plan(db, &format!("{LISTED_BY} AND p.id = ?2"), (Some("pat"), popular.id))),
                    ("profile_likes_self", explain_plan(db, LIKES_SELF, ("pat", MANY))),
                    ("delete_old", explain_plan(db, OLD_PROJECTS_SQL, (cutoff_gone,))),
                ])
            })
            .unwrap();
        for (name, plan) in queries {
            println!("EQP [{name}]: {plan}");
        }
    }

    #[test]
    #[ignore]
    fn bench_profile_explore_and_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (people, popular) = seed_10k_projects_hub(dir.path());
        let cutoff_gone = now() - WEEK;

        // Warm once and verify basic result counts.
        assert_eq!(people.explore(None, "").unwrap().len(), MANY as usize);
        assert_eq!(people.explore(Some("pat"), "").unwrap().len(), MANY as usize);
        assert!(!people.explore(None, "rust hub").unwrap().is_empty());
        assert_eq!(old_projects(&people, cutoff_gone).len(), 5);
        assert_eq!(people.one(&popular, Some("pat")).unwrap().hearts, 300);

        let (browse_anon_ns, browse_anon_iters) = median_ns(5, 5_000, || {
            let res = people.explore(None, "").unwrap();
            black_box(res.len());
        });
        let (browse_member_ns, browse_member_iters) = median_ns(5, 5_000, || {
            let res = people.explore(Some("pat"), "").unwrap();
            black_box(res.len());
        });
        let (search_ns, search_iters) = median_ns(5, 5_000, || {
            let res = people.explore(None, "rust hub").unwrap();
            black_box(res.len());
        });
        let (delete_old_ns, delete_old_iters) = median_ns(5, 50_000, || {
            let res = old_projects(&people, cutoff_gone);
            black_box(res.len());
        });
        let (one_likes_ns, one_likes_iters) = median_ns(5, 20_000, || {
            let one = people.one(&popular, Some("pat")).unwrap();
            let likes = people.read(|db| likes_of(db, "pat", Some("pat"))).unwrap();
            black_box((one.hearts, likes.len()));
        });

        println!("bench_profile_explore_and_gone (10k projects: 8k public, 1990 private, 10 gone, 50k old + 100 recent hearts, median of 5 runs):");
        println!("  explore_browse_anon:          {:10.3} us  ({browse_anon_iters} iters/run)", browse_anon_ns / 1000.0);
        println!("  explore_browse_member:        {:10.3} us  ({browse_member_iters} iters/run)", browse_member_ns / 1000.0);
        println!("  explore_search_2_words:       {:10.3} us  ({search_iters} iters/run)", search_ns / 1000.0);
        println!("  delete_old_query_10k_projects:{:10.3} us  ({delete_old_iters} iters/run)", delete_old_ns / 1000.0);
        println!("  one_and_likes_10k_projects:   {:10.3} us  ({one_likes_iters} iters/run)", one_likes_ns / 1000.0);
    }
}
