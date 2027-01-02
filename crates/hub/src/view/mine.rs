//! What concerns one person in a project, for the pages over all of theirs. Nothing here counts as a visit.

use super::{Face, Faces, LOOKED_AT, Landed, Mood, Worker, change, first_line, short, taken_back, workers};
use crate::mirror::ORIGIN;
use crate::project::{Project, View};
use crate::rows::{Change, Message, Submission, Workspace};
use crate::{Hub, reviews, talk};
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now};
use std::collections::HashMap;

/// What nobody has gone on with for so long isn't missed by anybody.
const WEEK: Millis = 7 * 24 * super::HOUR;

/// `+id` keeps SQLite on the `changes_at` index instead of scanning all of `changes` in reverse PK order.
const LATELY_SQL: &str = "SELECT id, at, agent, json_type(detail, '$.origin') IS NOT NULL, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE at >= ?1 AND kind <> 'start' ORDER BY +id DESC";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Somebody has asked them, and can be answered.
    Asks,
    /// Work of a guest that needs their yes.
    Yes,
    /// Work that didn't get onto trunk.
    Stuck,
}

/// Something for one person, and who wants it.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub why: Why,
    pub who: Face,
    pub text: String,
    /// A message, or work in line.
    pub thing: Ref,
    pub at: Millis,
}

/// A message in which somebody is named, or that answers them.
#[derive(Debug)]
pub struct Word {
    pub said: Wanted,
    pub is_answer: bool,
    pub is_new: bool,
}

/// A change as a number among others.
#[derive(Debug)]
pub struct Lately {
    pub at: Millis,
    pub who: Face,
    /// Whose agent that is, or themselves. Nobody, if that isn't known.
    pub person: Option<String>,
    pub lines: (i64, i64),
}

/// What somebody wants to know of a project when they look at all of theirs.
#[derive(Debug)]
pub struct Mine {
    /// When somebody did something there.
    pub seen: Millis,
    pub at_work: Vec<Worker>,
    /// What has landed since the time they asked for, the newest first.
    pub lately: Vec<Lately>,
    /// The newest, however old.
    pub newest: Vec<Landed>,
    /// Questions that they haven't answered, work of guests, and what failed and has nobody any more. The oldest first.
    pub waits: Vec<Wanted>,
    /// The newest state of trunk that was tried doesn't pass its checks.
    pub fails: bool,
}

impl Project {
    /// `most` is how many of the newest changes.
    pub fn mine(&self, me: &str, since: Millis, most: usize) -> Result<Mine> {
        self.read(|view| {
            let people = Faces::read(view)?;
            // `Faces` already holds every non-person agent; one read of `person` rows covers the rest without N+1 lookups.
            let persons: HashMap<String, (String, Millis)> = view
                .rows::<(String, String, Millis)>("SELECT name, owner, seen FROM agents WHERE person", ())?
                .into_iter()
                .map(|(name, owner, seen)| (name, (owner, seen)))
                .collect();
            let gone = taken_back(view)?;
            let landed: Vec<(ChangeId, Millis, String, bool, i64, i64)> = view.rows(LATELY_SQL, (since,))?;
            let lately = landed
                .into_iter()
                .filter(|(id, ..)| !gone.contains(id))
                .map(|(_, at, agent, from_git, added, removed)| {
                    let (n, person) = if from_git {
                        (None, None)
                    } else if let Some((n, a)) = people.all.get(&agent) {
                        (Some(*n), (!a.owner.is_empty()).then(|| a.owner.clone()))
                    } else {
                        (None, (persons.contains_key(&agent) && !agent.is_empty()).then(|| agent.clone()))
                    };
                    Lately { at, person, who: Face { name: agent, n, mood: Mood::Landed }, lines: (added, removed) }
                })
                .collect();
            let limit = i64::try_from(most.saturating_add(LOOKED_AT)).unwrap_or(i64::MAX);
            let newest = view.all::<Change>("WHERE kind <> 'start' ORDER BY id DESC LIMIT ?1", (limit,))?;
            let mut waits: Vec<Wanted> = talk::waiting(view, me)?.iter().map(|m| word(&people, m)).collect();
            waits.extend(lost(&people, &persons, me)?);
            waits.extend(yes(&people, me)?);
            waits.sort_by_key(|wanted| wanted.at);
            let seen = people.all.values().map(|(_, a)| a.seen).chain(persons.values().map(|(_, seen)| *seen)).max().unwrap_or(0);
            Ok(Mine {
                seen,
                at_work: workers(&people)?,
                lately,
                newest: newest.iter().filter(|c| !gone.contains(&c.id)).take(most).map(|c| change(&people, c)).collect(),
                waits,
                fails: passes(view)? == Some(false),
            })
        })
    }

    /// The work of guests that needs the yes of this person.
    pub fn needs_yes(&self, me: &str) -> Result<Vec<Wanted>> {
        self.read(|view| yes(&Faces::read(view)?, me))
    }
}

fn yes(people: &Faces, me: &str) -> Result<Vec<Wanted>> {
    let view = people.view;
    let all = reviews::of_guests(view)?.into_iter().filter_map(|s| reviews::host(view, &s).map(|host| (host.as_deref() == Some(me)).then_some(s)).transpose());
    all.map(|s| s.map(|s| handed_in(people, &s, Why::Yes))).collect()
}

/// What didn't get onto trunk, belongs to somebody, and has nobody who goes on with it.
fn lost(people: &Faces, persons: &HashMap<String, (String, Millis)>, me: &str) -> Result<Vec<Wanted>> {
    let view = people.view;
    let all: Vec<Submission> = view.all(
        "WHERE state IN ('failed', 'collided', 'changes') AND updated > ?1
           AND NOT EXISTS (SELECT 1 FROM submissions n WHERE n.workspace = submissions.workspace AND n.id > submissions.id)
           AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id = submissions.task AND t.state NOT IN ('open', 'taken'))
         ORDER BY id DESC",
        (now() - WEEK,),
    )?;
    if all.is_empty() {
        return Ok(vec![]);
    }
    let at_work: Vec<Workspace> = view.all("JOIN agents ON agents.workspace = workspaces.id WHERE workspaces.state = 'active'", ())?;
    let owner = view.project.people()?.into_iter().next();
    let mut lost = vec![];
    for s in &all {
        let has_somebody = at_work.iter().any(|w| (w.id == s.workspace || w.task.is_some() && w.task == s.task) && view.project.is_here(&w.agent));
        // Whoever has the project looks after what nobody has made.
        let behind = if s.detail.contains_key(ORIGIN) {
            None
        } else if let Some((_, a)) = people.all.get(&s.agent) {
            (!a.owner.is_empty()).then_some(a.owner.as_str())
        } else {
            persons.get(&s.agent).map(|(owner, _)| owner.as_str()).filter(|owner| !owner.is_empty())
        };
        if !has_somebody && behind.or(owner.as_deref()) == Some(me) {
            lost.push(handed_in(people, s, Why::Stuck));
        }
    }
    Ok(lost)
}

/// The newest state of trunk that was tried says it. A check that failed and then passed on the same files has passed.
fn passes(view: &View) -> Result<Option<bool>> {
    view.value(
        "SELECT min(passed) FROM (SELECT max(r.passed) AS passed FROM check_runs r WHERE NOT r.forgotten AND r.tree =
           (SELECT c.tree FROM (SELECT id, tree FROM changes ORDER BY id DESC LIMIT 20) c WHERE EXISTS (SELECT 1 FROM check_runs WHERE tree = c.tree AND NOT forgotten) ORDER BY c.id DESC LIMIT 1)
         GROUP BY r.name, r.run)",
        (),
    )
    .map(Option::flatten)
}

fn handed_in(people: &Faces, s: &Submission, why: Why) -> Wanted {
    Wanted { why, who: people.face(&s.agent, if why == Why::Stuck { Mood::Stuck } else { Mood::Waiting }), text: short(first_line(&s.summary), 200), thing: Ref::Submission(s.id), at: s.updated }
}

/// What is for all, or for everybody who has to do with a file, is for nobody by name.
/// `CROSS JOIN` keeps `receipts` as the outer loop so reverse PK walks and `receipts_unread` never flip to a `messages` scan.
const MEANT: &str = "CROSS JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.rank <= ?2 AND m.sender NOT IN ('', ?1) AND m.state <> 'replaced'";

fn words_for_sql() -> String {
    // `r.message DESC` walks `receipts`'s PK `(agent, message)` backwards and stops at `LIMIT`, avoiding a temp B-tree over all past receipts.
    format!(
        "SELECT m.id, m.sender, m.text, m.at, r.read IS NULL, coalesce((SELECT p.sender = ?1 FROM messages p WHERE p.id = m.reply_to), 0) \
         FROM receipts r {MEANT} ORDER BY r.message DESC LIMIT ?3"
    )
}

fn unread_words_sql(limit_one: bool) -> String {
    // `INDEXED BY receipts_unread` keeps unread checks O(unread) instead of scanning all historical read receipts in the PK.
    let (cols, limit) = if limit_one { ("1", " LIMIT 1") } else { ("r.message", "") };
    format!("SELECT {cols} FROM receipts r INDEXED BY receipts_unread {MEANT} AND r.read IS NULL{limit}")
}

impl Project {
    /// What was said to somebody by name, and what answers them, the newest first.
    pub fn words_for(&self, me: &str, most: usize) -> Result<Vec<Word>> {
        self.read(|view| {
            let limit = i64::try_from(most).unwrap_or(i64::MAX);
            let found: Vec<(MessageId, String, String, Millis, bool, bool)> = view.rows(&words_for_sql(), (me, talk::rank::DIRECT, limit))?;
            if found.is_empty() {
                return Ok(vec![]);
            }
            let people = Faces::read(view)?;
            Ok(found
                .into_iter()
                .map(|(id, sender, text, at, is_new, is_answer)| Word { said: asked(&people, id, &sender, &text, at), is_answer, is_new })
                .collect())
        })
    }

    /// They want nothing of it to be new any more.
    pub fn saw_words(&self, me: &str) -> Result<()> {
        let new: Vec<MessageId> = self.read(|view| view.column(&unread_words_sql(false), (me, talk::rank::DIRECT)))?;
        if new.is_empty() {
            return Ok(());
        }
        self.saw(me, &new)
    }
}

impl Hub {
    /// Whether any project of somebody has such words that are new. Every page asks, so a project that is closed
    /// isn't opened again for it.
    pub fn has_words(&self, me: &str) -> Result<bool> {
        let sql = unread_words_sql(true);
        let has = |place| {
            let memory = self.memory(place);
            let now = memory.bell.news();
            if let Some((at, has)) = memory.has_words.lock().get(me) && *at == now {
                return *has;
            }
            // One that is damaged says so elsewhere.
            let has = self.reach(place).and_then(|project| project.read(|view| view.value::<i64>(&sql, (me, talk::rank::DIRECT)))).is_ok_and(|found| found.is_some());
            memory.has_words.lock().insert(me.into(), (now, has));
            has
        };
        Ok(self.people.projects_of(me)?.iter().any(has))
    }
}

fn word(people: &Faces, m: &Message) -> Wanted {
    asked(people, m.id, &m.sender, &m.text, m.at)
}

fn asked(people: &Faces, id: MessageId, sender: &str, text: &str, at: Millis) -> Wanted {
    Wanted { why: Why::Asks, who: people.face(sender, Mood::Waiting), text: short(&first_line(talk::without_names(text)).replace('`', ""), 200), thing: Ref::Message(id), at }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::called;
    use crate::project::Tx;
    use knujia_core::objects::EMPTY_TREE;
    use std::time::{Duration, Instant};

    /// Creates an isolated Hub with `"pat"` as home owner and one open project `"p"`.
    fn setup() -> (tempfile::TempDir, Hub, std::sync::Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::open(dir.path()).unwrap();
        hub.people.home("pat").unwrap();
        let project = hub.begin("pat", "p").unwrap();
        (dir, hub, project)
    }

    fn add_agent(tx: &Tx, name: &str, owner: &str, person: bool, seen: Millis) {
        tx.run(
            "INSERT INTO agents (name, owner, person, model, session, at, seen, heard) VALUES (?1, ?2, ?3, '', '', ?4, ?4, ?4)",
            (name, owner, person, seen),
        )
        .unwrap();
    }

    fn add_change(tx: &Tx, id: i64, kind: &str, agent: &str, detail: &str, at: Millis, added: Option<i64>, removed: Option<i64>) {
        tx.run(
            "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at, added, removed)
             VALUES (?1, ?2, ?2, ?3, ?4, '', ?5, '', '', '', ?6, ?7, ?8, ?9)",
            (id, *EMPTY_TREE, kind, agent, format!("Change {id}"), detail, at, added, removed),
        )
        .unwrap();
    }

    /// Reference implementation of the original `lately` computation for equivalence testing.
    fn reference_lately(project: &Project, since: Millis) -> Vec<(Millis, Face, Option<String>, (i64, i64))> {
        project
            .read(|view| {
                let people = Faces::read(view)?;
                let gone = taken_back(view)?;
                let landed = view.all::<Change>("WHERE at >= ?1 AND kind <> 'start' ORDER BY id DESC", (since,))?;
                landed
                    .iter()
                    .filter(|c| !gone.contains(&c.id))
                    .map(|c| {
                        let who = people.author(&c.agent, &c.detail, Mood::Landed);
                        let person = called::maker(view, &c.agent, &c.detail)?.map(|a| if a.person { a.name } else { a.owner }).filter(|name| !name.is_empty());
                        Ok((c.at, who, person, (c.added.unwrap_or(0), c.removed.unwrap_or(0))))
                    })
                    .collect()
            })
            .unwrap()
    }

    fn plan(project: &Project, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
        project
            .read(|view| Ok(view.rows::<(i64, i64, i64, String)>(&format!("EXPLAIN QUERY PLAN {sql}"), params)?.into_iter().map(|(.., detail)| detail).collect()))
            .unwrap()
    }

    #[test]
    fn mine_lately_attributes_people_agents_git_and_excludes_taken_back() {
        let (_dir, _hub, project) = setup();
        let since: Millis = 1_000_000;
        project
            .write(|tx| {
                // Non-person agents get face indices 0, 1, 2 in id order.
                add_agent(tx, "pat", "pat", true, 500);
                add_agent(tx, "ann", "", true, 9_999);
                add_agent(tx, "Basil", "pat", false, 1_000);
                add_agent(tx, "Chili", "", false, 2_000);
                add_agent(tx, "Fig", "ann", false, 3_000);

                // id 1 is the initial 'start' change; give it a recent timestamp to prove kind <> 'start' holds.
                tx.run("UPDATE changes SET at = ?1 WHERE id = 1", (since + 500,)).unwrap();

                // Older than `since`: excluded from `lately`, present in `newest`.
                add_change(tx, 2, "land", "Basil", "{}", since - 1, Some(1), Some(0));
                // Exact boundary `at == since`: included.
                add_change(tx, 3, "land", "Basil", "{}", since, Some(10), Some(2));
                // Person directly (NULL line counts -> (0, 0)).
                add_change(tx, 4, "land", "pat", "{}", since + 10, None, None);
                // Person whose `owner` column is empty still attributes to their own name.
                add_change(tx, 5, "land", "ann", "{}", since + 20, Some(3), Some(1));
                // Agent with empty `owner` -> person is None, face index kept.
                add_change(tx, 6, "land", "Chili", "{}", since + 30, Some(4), Some(0));
                // Git commit whose author name collides with an agent -> no face index, no person.
                add_change(tx, 7, "import", "Basil", r#"{"origin":{"commit":"abc"}}"#, since + 40, Some(5), Some(5));
                // Git commit with explicit `"origin": null` matching a person's name -> still Git.
                add_change(tx, 8, "import", "pat", r#"{"origin":null}"#, since + 50, Some(6), Some(1));
                // Unknown agent not in `agents` table -> no face index, no person.
                add_change(tx, 9, "land", "ghost", "{}", since + 60, Some(7), Some(2));
                // Out-of-order timestamps: id 10 has larger `at` than id 11, but order MUST be id DESC.
                add_change(tx, 10, "land", "Fig", "{}", since + 200, Some(8), Some(3));
                add_change(tx, 11, "land", "Basil", "{}", since + 100, Some(9), Some(4));

                // id 12 is taken back by id 13 -> both excluded.
                add_change(tx, 12, "land", "Basil", "{}", since + 110, Some(11), Some(0));
                add_change(tx, 13, "undo", "Basil", "{}", since + 120, Some(0), Some(11));
                // id 14 is taken back by id 15, which is itself taken back by id 16 -> id 14 stays!
                add_change(tx, 14, "land", "Fig", "{}", since + 130, Some(12), Some(0));
                add_change(tx, 15, "undo", "Fig", "{}", since + 140, Some(0), Some(12));
                add_change(tx, 16, "undo", "Fig", "{}", since + 150, Some(12), Some(0));

                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'Basil', 'landed', 1, ?1, ?1, '', '[]', 1, 1)",
                    (*EMPTY_TREE,),
                )
                .unwrap();
                for (sub, undoes, change_id) in [(1, 12, 13), (2, 14, 15), (3, 15, 16)] {
                    tx.run(
                        "INSERT INTO submissions (id, workspace, agent, model, undoes, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, change, at, updated)
                         VALUES (?1, 1, 'Basil', '', ?2, ?3, 1, ?3, ?3, 'undo', '', '', '[]', 0, 'landed', '{}', ?4, 1, 1)",
                        (sub, undoes, *EMPTY_TREE, change_id),
                    )
                    .unwrap();
                }
                Ok(())
            })
            .unwrap();

        let mine = project.mine("pat", since, 5).unwrap();
        assert_eq!(mine.seen, 9_999);

        // Exact equivalence with reference logic.
        let actual: Vec<_> = mine.lately.iter().map(|l| (l.at, l.who.clone(), l.person.clone(), l.lines)).collect();
        let expected = reference_lately(&project, since);
        assert_eq!(actual, expected);

        // Explicit verification of order (id DESC: 14, 11, 10, 9, 8, 7, 6, 5, 4, 3) and attributions.
        let summary: Vec<(&str, Option<u32>, Option<&str>, (i64, i64))> =
            mine.lately.iter().map(|l| (l.who.name.as_str(), l.who.n, l.person.as_deref(), l.lines)).collect();
        assert_eq!(
            summary,
            vec![
                ("Fig", Some(2), Some("ann"), (12, 0)),       // id 14 (double-undone -> still here)
                ("Basil", Some(0), Some("pat"), (9, 4)),      // id 11 (older `at` than id 10, comes first!)
                ("Fig", Some(2), Some("ann"), (8, 3)),        // id 10
                ("ghost", None, None, (7, 2)),                // id 9 (unknown agent)
                ("pat", None, None, (6, 1)),                  // id 8 (Git commit with null origin)
                ("Basil", None, None, (5, 5)),                // id 7 (Git commit matching agent name)
                ("Chili", Some(1), None, (4, 0)),             // id 6 (agent with empty owner)
                ("ann", None, Some("ann"), (3, 1)),           // id 5 (person with empty owner)
                ("pat", None, Some("pat"), (0, 0)),           // id 4 (person with NULL line counts)
                ("Basil", Some(0), Some("pat"), (10, 2)),     // id 3 (exact `at == since` boundary)
            ]
        );
        // `newest` excludes taken-back (16, 15, 13, 12) and caps at `most = 5`.
        let newest_ids: Vec<ChangeId> = mine.newest.iter().map(|c| c.id).collect();
        assert_eq!(newest_ids, vec![ChangeId(14), ChangeId(11), ChangeId(10), ChangeId(9), ChangeId(8)]);
    }

    #[test]
    fn mine_lately_uses_changes_at_index() {
        assert_eq!(ORIGIN, "origin");
        let (_dir, _hub, project) = setup();
        let since: Millis = 1_000_000;
        project
            .write(|tx| {
                for id in 2..=200 {
                    add_change(tx, id, "land", "Basil", "{}", if id > 190 { since + id } else { id * 10 }, Some(1), Some(0));
                }
                Ok(())
            })
            .unwrap();

        let check_plan = || {
            let steps = plan(&project, LATELY_SQL, (since,));
            assert!(steps.iter().any(|s| s.contains("USING INDEX changes_at")), "expected changes_at index, got: {steps:?}");
            assert!(!steps.iter().any(|s| s == "SCAN changes"), "unexpected full table scan: {steps:?}");
        };
        check_plan();
        // Plan stays on `changes_at` even after ANALYZE populates sqlite_stat1.
        project.write(|tx| tx.run("ANALYZE", ()).map(drop)).unwrap();
        check_plan();
    }

    #[test]
    fn mine_seen_matches_sql_max_across_empty_agents_and_people() {
        let (_dir, _hub, project) = setup();
        // Empty agents table -> seen is 0.
        assert_eq!(project.mine("pat", 0, 5).unwrap().seen, 0);

        // Only a person (negative timestamp edge case).
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, -50);
                Ok(())
            })
            .unwrap();
        assert_eq!(project.mine("pat", 0, 5).unwrap().seen, -50);

        // Non-person agent with newer `seen`.
        project
            .write(|tx| {
                add_agent(tx, "Basil", "pat", false, 42_000);
                Ok(())
            })
            .unwrap();
        assert_eq!(project.mine("pat", 0, 5).unwrap().seen, 42_000);
    }

    #[test]
    fn mine_lost_attributes_stuck_submissions_without_active_worker() {
        let (_dir, _hub, project) = setup();
        let recent = now() - 60_000;
        let stale = now() - WEEK - 60_000;
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, recent);
                add_agent(tx, "ann", "ann", true, recent);
                add_agent(tx, "Basil", "pat", false, recent);
                add_agent(tx, "Fig", "ann", false, recent);
                add_agent(tx, "Chili", "", false, recent);

                for w in 1..=6 {
                    tx.run(
                        "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'Basil', 'closed', 1, ?2, ?2, '', '[]', ?3, ?3)",
                        (w, *EMPTY_TREE, recent),
                    )
                    .unwrap();
                }
                tx.run(
                    "INSERT INTO tasks (id, title, spec, priority, state, made_by, result, at, updated) VALUES (1, 'Done task', '', 1, 'done', 'pat', '', ?1, ?1)",
                    (recent,),
                )
                .unwrap();

                let add_sub = |id: i64, ws: i64, agent: &str, task: Option<i64>, state: &str, detail: &str, updated: Millis| {
                    tx.run(
                        "INSERT INTO submissions (id, workspace, agent, model, task, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                         VALUES (?1, ?2, ?3, '', ?4, ?5, 1, ?5, ?5, ?6, '', '', '[]', 0, ?7, ?8, ?9, ?9)",
                        (id, ws, agent, task, *EMPTY_TREE, format!("Sub {id}"), state, detail, updated),
                    )
                    .unwrap();
                };

                // S1: Basil (owner pat) failed recently -> belongs to pat.
                add_sub(1, 1, "Basil", None, "failed", "{}", recent);
                // S2: Fig (owner ann) failed recently -> belongs to ann, not pat.
                add_sub(2, 2, "Fig", None, "failed", "{}", recent);
                // S3: Chili (empty owner) collided -> falls back to project owner (pat).
                add_sub(3, 3, "Chili", None, "collided", "{}", recent + 1);
                // S4: Git origin -> person_behind is None -> falls back to project owner (pat).
                add_sub(4, 4, "Fig", None, "changes", r#"{"origin":{"commit":"abc"}}"#, recent + 2);
                // S5 superseded by S6 on workspace 5 -> neither is lost.
                add_sub(5, 5, "Basil", None, "failed", "{}", recent);
                add_sub(6, 5, "Basil", None, "landed", "{}", recent + 3);
                // S7 on a 'done' task -> not lost.
                add_sub(7, 6, "Basil", Some(1), "failed", "{}", recent);
                // S8 older than WEEK -> not lost.
                add_sub(8, 6, "Basil", None, "failed", "{}", stale);
                Ok(())
            })
            .unwrap();

        let pat = project.mine("pat", recent, 5).unwrap();
        let stuck_pat: Vec<Ref> = pat.waits.iter().filter(|w| w.why == Why::Stuck).map(|w| w.thing).collect();
        assert_eq!(stuck_pat, vec![Ref::Submission(SubmissionId(1)), Ref::Submission(SubmissionId(3)), Ref::Submission(SubmissionId(4))]);

        let ann = project.mine("ann", recent, 5).unwrap();
        let stuck_ann: Vec<Ref> = ann.waits.iter().filter(|w| w.why == Why::Stuck).map(|w| w.thing).collect();
        assert_eq!(stuck_ann, vec![Ref::Submission(SubmissionId(2))]);
    }

    #[test]
    fn words_for_returns_newest_direct_messages_with_flags_and_filters() {
        let (_dir, _hub, project) = setup();
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, 10);
                add_agent(tx, "Basil", "pat", false, 20);
                add_agent(tx, "Chili", "pat", false, 30);

                let add_msg = |id: i64, sender: &str, text: &str, reply_to: Option<i64>, state: &str, at: Millis| {
                    tx.run(
                        "INSERT INTO messages (id, sender, target, text, reply_to, state, at) VALUES (?1, ?2, '', ?3, ?4, ?5, ?6)",
                        (id, sender, text, reply_to, state, at),
                    )
                    .unwrap();
                };
                let add_rcpt = |agent: &str, msg: i64, rank: i64, read: Option<Millis>| {
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, ?3, ?4)", (agent, msg, rank, read)).unwrap();
                };

                // M1: pat's own message (excluded by sender <> pat, used as reply target).
                add_msg(1, "pat", "How is trunk?", None, "open", 100);
                add_rcpt("pat", 1, talk::rank::DIRECT, None);

                // M2: Basil's replaced message from pat (excluded by state <> replaced; also reply target).
                add_msg(2, "pat", "Old question", None, "replaced", 101);

                // M3: Basil replies to M1, rank ANSWER, read -> included, is_answer = true, is_new = false.
                add_msg(3, "Basil", "@pat `trunk` is green.\nSecond line", Some(1), "said", 200);
                add_rcpt("pat", 3, talk::rank::ANSWER, Some(205));

                // M4: Chili replies to Basil (M3), rank DIRECT, unread -> included, is_answer = false, is_new = true.
                add_msg(4, "Chili", "@pat Checks pass", Some(3), "said", 300);
                add_rcpt("pat", 4, talk::rank::DIRECT, None);

                // M5: Hub message (empty sender) -> excluded even with rank PERSON.
                add_msg(5, "", "Hub notice", None, "said", 400);
                add_rcpt("pat", 5, talk::rank::PERSON, None);

                // M6: Replaced message -> excluded.
                add_msg(6, "Basil", "@pat Superseded", None, "replaced", 500);
                add_rcpt("pat", 6, talk::rank::DIRECT, None);

                // M7..M9: ranks HUB (3), GROUP (4), ALL (5) -> all excluded (> DIRECT).
                for (id, rank) in [(7, talk::rank::HUB), (8, talk::rank::GROUP), (9, talk::rank::ALL)] {
                    add_msg(id, "Basil", "Broadcast", None, "said", 500 + id);
                    add_rcpt("pat", id, rank, None);
                }

                // M10: Basil replies to pat's replaced M2, rank PERSON (0), unread -> included, is_answer = true, is_new = true.
                add_msg(10, "Basil", "@pat @Chili Answered old", Some(2), "said", 600);
                add_rcpt("pat", 10, talk::rank::PERSON, None);
                add_rcpt("Chili", 10, talk::rank::DIRECT, None);
                Ok(())
            })
            .unwrap();

        let all = project.words_for("pat", 20).unwrap();
        let got: Vec<(Ref, &str, Option<u32>, &str, Millis, bool, bool)> = all
            .iter()
            .map(|w| (w.said.thing, w.said.who.name.as_str(), w.said.who.n, w.said.text.as_str(), w.said.at, w.is_answer, w.is_new))
            .collect();
        assert_eq!(
            got,
            vec![
                (Ref::Message(MessageId(10)), "Basil", Some(0), "Answered old", 600, true, true),
                (Ref::Message(MessageId(4)), "Chili", Some(1), "Checks pass", 300, false, true),
                (Ref::Message(MessageId(3)), "Basil", Some(0), "trunk is green.", 200, true, false),
            ]
        );

        // `most` limit is respected, including 0.
        assert_eq!(project.words_for("pat", 2).unwrap().len(), 2);
        assert!(project.words_for("pat", 0).unwrap().is_empty());
        assert!(project.words_for("nobody", 10).unwrap().is_empty());

        // Exact equivalence against the original multi-query `words_for` logic.
        let reference: Vec<(Ref, String, Option<u32>, String, Millis, bool, bool)> = project
            .read(|view| {
                let people = Faces::read(view)?;
                let found = view.rows::<(MessageId, bool)>(
                    "SELECT m.id, r.read IS NULL FROM receipts r JOIN messages m ON m.id = r.message
                     WHERE r.agent = ?1 AND r.rank <= ?2 AND m.sender NOT IN ('', ?1) AND m.state <> 'replaced'
                     ORDER BY m.id DESC LIMIT ?3",
                    ("pat", talk::rank::DIRECT, 20i64),
                )?;
                found
                    .into_iter()
                    .map(|(id, is_new)| {
                        let m = view.message(id)?;
                        let is_answer = m.reply_to.map(|id| view.message(id)).transpose()?.is_some_and(|p| p.sender == "pat");
                        let said = word(&people, &m);
                        Ok((said.thing, said.who.name, said.who.n, said.text, said.at, is_answer, is_new))
                    })
                    .collect()
            })
            .unwrap();
        let actual: Vec<_> = all.iter().map(|w| (w.said.thing, w.said.who.name.clone(), w.said.who.n, w.said.text.clone(), w.said.at, w.is_answer, w.is_new)).collect();
        assert_eq!(actual, reference);
    }

    #[test]
    fn words_for_and_unread_queries_avoid_temp_btree_and_use_indexes() {
        let (_dir, _hub, project) = setup();
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, 10);
                add_agent(tx, "Basil", "pat", false, 20);
                for id in 1..=200 {
                    tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (?1, 'Basil', '', '@pat hi', 'said', ?1)", (id,)).unwrap();
                    let read = (id <= 195).then_some(id);
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES ('pat', ?1, ?2, ?3)", (id, talk::rank::DIRECT, read)).unwrap();
                }
                Ok(())
            })
            .unwrap();

        let check_plans = || {
            let wf = plan(&project, &words_for_sql(), ("pat", talk::rank::DIRECT, 20i64));
            assert!(wf.iter().any(|s| s.contains("SEARCH r USING PRIMARY KEY (agent=?)")), "expected receipts PK reverse walk, got: {wf:?}");
            assert!(wf.iter().any(|s| s.contains("SEARCH m USING INTEGER PRIMARY KEY")), "expected messages PK lookup, got: {wf:?}");
            assert!(!wf.iter().any(|s| s.contains("TEMP B-TREE")), "unexpected temp B-tree in words_for: {wf:?}");
            assert!(!wf.iter().any(|s| s.starts_with("SCAN ")), "unexpected table scan in words_for: {wf:?}");

            for (label, sql) in [("saw_words", unread_words_sql(false)), ("has_words", unread_words_sql(true))] {
                let steps = plan(&project, &sql, ("pat", talk::rank::DIRECT));
                assert!(steps.iter().any(|s| s.contains("USING COVERING INDEX receipts_unread")), "{label}: expected receipts_unread covering index, got: {steps:?}");
                assert!(steps.iter().any(|s| s.contains("SEARCH m USING INTEGER PRIMARY KEY")), "{label}: expected messages PK lookup, got: {steps:?}");
                assert!(!steps.iter().any(|s| s.contains("TEMP B-TREE")), "{label}: unexpected temp B-tree: {steps:?}");
                assert!(!steps.iter().any(|s| s.starts_with("SCAN ")), "{label}: unexpected table scan: {steps:?}");
            }
        };

        check_plans();
        // Plans remain optimal even after ANALYZE populates sqlite_stat1.
        project.write(|tx| tx.run("ANALYZE", ()).map(drop)).unwrap();
        check_plans();
    }

    #[test]
    fn saw_words_and_has_words_track_unread_direct_messages() {
        let (_dir, hub, project) = setup();
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, 10);
                add_agent(tx, "Basil", "pat", false, 20);
                // Non-direct / hub / own / replaced / already-read messages do NOT trigger has_words.
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (1, 'Basil', 'all', 'hi all', 'said', 100)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('pat', 1, ?1)", (talk::rank::ALL,)).unwrap();
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (2, '', '', 'hub', 'said', 101)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('pat', 2, ?1)", (talk::rank::DIRECT,)).unwrap();
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (3, 'pat', '', 'self', 'said', 102)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('pat', 3, ?1)", (talk::rank::DIRECT,)).unwrap();
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (4, 'Basil', '', 'old', 'replaced', 103)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('pat', 4, ?1)", (talk::rank::DIRECT,)).unwrap();
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (5, 'Basil', '', 'seen', 'said', 104)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES ('pat', 5, ?1, 105)", (talk::rank::DIRECT,)).unwrap();
                Ok(())
            })
            .unwrap();

        assert!(!hub.has_words("pat").unwrap());

        // Adding an unread direct message turns `has_words` on.
        project
            .write(|tx| {
                tx.run("INSERT INTO messages (id, sender, target, text, state, at) VALUES (6, 'Basil', '', '@pat Ping', 'said', 200)", ()).unwrap();
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('pat', 6, ?1)", (talk::rank::DIRECT,)).unwrap();
                Ok(())
            })
            .unwrap();
        assert!(hub.has_words("pat").unwrap());
        assert_eq!(project.words_for("pat", 10).unwrap().iter().filter(|w| w.is_new).count(), 1);

        // `saw_words` marks it read and clears `has_words`.
        project.saw_words("pat").unwrap();
        assert!(!hub.has_words("pat").unwrap());
        assert_eq!(project.words_for("pat", 10).unwrap().iter().filter(|w| w.is_new).count(), 0);
        // Calling again with nothing unread is a clean no-op.
        project.saw_words("pat").unwrap();
        assert!(!hub.has_words("pat").unwrap());
    }

    fn median(mut times: Vec<Duration>) -> Duration {
        times.sort_unstable();
        times[times.len() / 2]
    }

    fn time_5(mut f: impl FnMut()) -> (Duration, Vec<Duration>) {
        // Warmup run so SQLite page & statement caches are hot.
        f();
        let mut runs = Vec::with_capacity(5);
        for _ in 0..5 {
            let start = Instant::now();
            f();
            runs.push(start.elapsed());
        }
        (median(runs.clone()), runs)
    }

    /// Reproducible `--release` benchmark for `mine`, `words_for`, `saw_words`, and `has_words`
    /// on a realistic project with 100,000 `changes` (~50 in last 24h) and 20,000 read + 5 unread `receipts`.
    ///
    /// Run with:
    /// `cargo test -p knujia-hub --release --lib view::mine::tests::benchmark_mine_and_words_for_large_project -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn benchmark_mine_and_words_for_large_project() {
        const TOTAL_CHANGES: i64 = 100_000;
        const RECENT_CHANGES: i64 = 50;
        const READ_RECEIPTS: i64 = 20_000;
        const UNREAD_RECEIPTS: i64 = 5;

        let (_dir, hub, project) = setup();
        let t_now = now();
        let since = t_now - 86_400_000;
        let old_base = since - 365 * 86_400_000;
        let detail = r#"{"checks":[{"name":"test","passed":true,"ms":420}],"reviews":[{"by":"Fig","model":"claude-opus-5-6","text":"Looks good."}]}"#;
        let git_detail = r#"{"origin":{"commit":"0123456789abcdef0123456789abcdef01234567"}}"#;

        let seed_start = Instant::now();
        project
            .write(|tx| {
                add_agent(tx, "pat", "pat", true, t_now);
                add_agent(tx, "ann", "ann", true, t_now - 5_000);
                for i in 0..30 {
                    let owner = if i % 2 == 0 { "pat" } else { "ann" };
                    add_agent(tx, &format!("Agent{i}"), owner, false, t_now - i * 1_000);
                }

                // Seed changes 2..=TOTAL_CHANGES (id 1 is the 'start' change created by Project::open).
                let old_end = TOTAL_CHANGES - RECENT_CHANGES;
                for id in 2..=TOTAL_CHANGES {
                    let is_recent = id > old_end;
                    let at = if is_recent { since + (id - old_end) * 1_000 } else { old_base + id * 1_000 };
                    let (agent, d) = if is_recent && id == TOTAL_CHANGES - 1 {
                        ("pat".to_string(), detail)
                    } else if is_recent && id == TOTAL_CHANGES - 2 {
                        ("Agent0".to_string(), git_detail)
                    } else {
                        (format!("Agent{}", id % 30), detail)
                    };
                    tx.run(
                        "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at, added, removed)
                         VALUES (?1, ?2, ?2, 'land', ?3, 'claude-opus-5-6', 'Fix a subtle bug in the parser', 'It skipped trailing bytes.', 'Considered rewriting.', '', ?4, ?5, 12, 4)",
                        (id, *EMPTY_TREE, agent, d, at),
                    )
                    .unwrap();
                }

                // Seed 20,000 historical read receipts + 5 unread receipts for "pat".
                tx.run(
                    "INSERT INTO messages (id, sender, target, text, state, at) VALUES (1, 'pat', 'all', 'Status?', 'open', ?1)",
                    (old_base,),
                )
                .unwrap();
                let total_msgs = READ_RECEIPTS + UNREAD_RECEIPTS;
                for id in 2..=total_msgs + 1 {
                    let at = old_base + id * 1_000;
                    let reply_to = (id % 4 == 0).then_some(1i64);
                    let agent = format!("Agent{}", id % 30);
                    tx.run(
                        "INSERT INTO messages (id, sender, target, text, reply_to, state, at) VALUES (?1, ?2, '', '@pat Update on task progress', ?3, 'said', ?4)",
                        (id, agent, reply_to, at),
                    )
                    .unwrap();
                    let is_unread = id > READ_RECEIPTS + 1;
                    let read = (!is_unread).then_some(at + 100);
                    let rank = if is_unread { talk::rank::DIRECT } else if id % 3 == 0 { talk::rank::ALL } else { talk::rank::DIRECT };
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES ('pat', ?1, ?2, ?3)", (id, rank, read)).unwrap();
                }
                Ok(())
            })
            .unwrap();
        eprintln!("Seeded {TOTAL_CHANGES} changes ({RECENT_CHANGES} recent) and {READ_RECEIPTS} read + {UNREAD_RECEIPTS} unread receipts in {:?}", seed_start.elapsed());

        // Print EXPLAIN QUERY PLAN for the active queries.
        eprintln!("--- EXPLAIN QUERY PLAN ---");
        eprintln!("mine lately: {:?}", plan(&project, LATELY_SQL, (since,)));
        eprintln!("words_for:   {:?}", plan(&project, &words_for_sql(), ("pat", talk::rank::DIRECT, 20i64)));
        eprintln!("saw_words:   {:?}", plan(&project, &unread_words_sql(false), ("pat", talk::rank::DIRECT)));
        eprintln!("has_words:   {:?}", plan(&project, &unread_words_sql(true), ("pat", talk::rank::DIRECT)));
        eprintln!(
            "passes():                             {:?}",
            plan(
                &project,
                "SELECT min(passed) FROM (SELECT max(r.passed) AS passed FROM check_runs r WHERE NOT r.forgotten AND r.tree =
                   (SELECT c.tree FROM (SELECT id, tree FROM changes ORDER BY id DESC LIMIT 20) c WHERE EXISTS (SELECT 1 FROM check_runs WHERE tree = c.tree AND NOT forgotten) ORDER BY c.id DESC LIMIT 1)
                 GROUP BY r.name, r.run)",
                (),
            )
        );
        eprintln!(
            "lost():                               {:?}",
            plan(
                &project,
                "SELECT id FROM submissions WHERE state IN ('failed', 'collided', 'changes') AND updated > ?1
                   AND NOT EXISTS (SELECT 1 FROM submissions n WHERE n.workspace = submissions.workspace AND n.id > submissions.id)
                   AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id = submissions.task AND t.state NOT IN ('open', 'taken'))
                 ORDER BY id DESC",
                (t_now - WEEK,),
            )
        );

        let (mine_med, mine_runs) = time_5(|| {
            let m = project.mine("pat", since, 20).unwrap();
            assert_eq!(m.lately.len(), RECENT_CHANGES as usize);
            assert_eq!(m.newest.len(), 20);
        });

        let (words_med, words_runs) = time_5(|| {
            let w = project.words_for("pat", 20).unwrap();
            assert_eq!(w.len(), 20);
            assert_eq!(w.iter().filter(|w| w.is_new).count(), UNREAD_RECEIPTS as usize);
        });

        let place = hub.people.projects_of("pat").unwrap().pop().unwrap();
        let (has_unread_med, has_unread_runs) = time_5(|| {
            hub.memory(&place).has_words.lock().clear();
            assert!(hub.has_words("pat").unwrap());
        });

        // Mark all read and measure the 0-unread read-only path of `saw_words` and `has_words`.
        project.saw_words("pat").unwrap();
        let (saw_empty_med, saw_empty_runs) = time_5(|| {
            project.saw_words("pat").unwrap();
        });
        let (has_empty_med, has_empty_runs) = time_5(|| {
            hub.memory(&place).has_words.lock().clear();
            assert!(!hub.has_words("pat").unwrap());
        });

        // Measure `saw_words` when 5 receipts are unread (resetting those 5 rows outside the timer).
        let mut saw_5_runs = Vec::with_capacity(5);
        for round in 0..6 {
            project
                .write(|tx| {
                    tx.run("UPDATE receipts SET read = NULL WHERE agent = 'pat' AND message > ?1", (READ_RECEIPTS + 1,)).unwrap();
                    Ok(())
                })
                .unwrap();
            let start = Instant::now();
            project.saw_words("pat").unwrap();
            let elapsed = start.elapsed();
            if round > 0 {
                saw_5_runs.push(elapsed);
            }
        }
        let saw_5_med = median(saw_5_runs.clone());

        eprintln!("--- BENCHMARK RESULTS (median of 5 runs) ---");
        eprintln!("project.mine(pat, 24h, 20):        median = {:>8.3} ms  (runs: {:?})", mine_med.as_secs_f64() * 1000.0, mine_runs);
        eprintln!("project.words_for(pat, 20):        median = {:>8.3} ms  (runs: {:?})", words_med.as_secs_f64() * 1000.0, words_runs);
        eprintln!("project.saw_words(pat) [0 unread]: median = {:>8.3} ms  (runs: {:?})", saw_empty_med.as_secs_f64() * 1000.0, saw_empty_runs);
        eprintln!("project.saw_words(pat) [5 unread]: median = {:>8.3} ms  (runs: {:?})", saw_5_med.as_secs_f64() * 1000.0, saw_5_runs);
        eprintln!("hub.has_words(pat)     [5 unread]: median = {:>8.3} ms  (runs: {:?})", has_unread_med.as_secs_f64() * 1000.0, has_unread_runs);
        eprintln!("hub.has_words(pat)     [0 unread]: median = {:>8.3} ms  (runs: {:?})", has_empty_med.as_secs_f64() * 1000.0, has_empty_runs);
    }
}
