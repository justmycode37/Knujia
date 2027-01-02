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
use rusqlite::{Connection, OptionalExtension, Params};
use std::collections::HashMap;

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

const LISTED: &str = "SELECT p.id, p.owner, p.name, p.since, p.file, EXISTS (SELECT 1 FROM members WHERE project = p.id AND person = ?1) AS own,
     p.says, (SELECT count(*) FROM hearts WHERE project = p.id) AS hearts, EXISTS (SELECT 1 FROM hearts WHERE project = p.id AND person = ?1)
   FROM projects p WHERE p.gone IS NULL AND (p.since IS NOT NULL OR own)";

/// The first two parameters are who looks, and one more.
fn listed(db: &Connection, rest: &str, by: Option<&str>, params: impl Params) -> Result<Vec<Listed>> {
    let mut all = db.prepare_cached(&format!("{LISTED} {rest}"))?;
    let rows = all.query_map(params, |row| {
        let owner: String = row.get(1)?;
        let role = match row.get(5)? {
            false => Role::Outside,
            true if by == Some(&*owner) => Role::Owner,
            true => Role::Team,
        };
        let place = Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, unsure: false, gone: None, file: row.get(4)? };
        Ok(Listed { place, says: row.get(6)?, hearts: row.get::<_, i64>(7)? as usize, is_liked: row.get(8)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl People {
    /// Public projects, those that got the most hearts lately first. Every word of `search` has to be in the name, in
    /// what the project says about itself, or in the name of whose it is.
    pub fn explore(&self, by: Option<&str>, search: &str) -> Result<Vec<Listed>> {
        let words: Vec<String> = search.split_whitespace().take(WORDS).map(|word| word.trim_start_matches('@').to_lowercase()).collect();
        let words = serde_json::to_string(&words)?;
        let order = "AND p.since IS NOT NULL AND NOT EXISTS (SELECT 1 FROM json_each(?4) WHERE instr(lower(p.owner || '/' || p.name || ' ' || p.says), value) = 0) ORDER BY (SELECT count(*) FROM hearts WHERE project = p.id AND at > ?2) DESC, hearts DESC, p.id DESC LIMIT ?3";
        self.read(|db| listed(db, order, by, (by, now() - LATELY, MANY, words)))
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
            let likes = listed(db, "AND p.id IN (SELECT project FROM hearts WHERE person = ?2) ORDER BY hearts DESC, p.id DESC LIMIT ?3", by, (by, name, MANY))?;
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
