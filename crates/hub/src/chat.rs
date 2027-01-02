//! The one chat of a project, as it is read: by agents with `show chat`, by people on its page, and next
//! to what it is about. How something gets into it, and who hears it when, is in `talk`.

use crate::project::{Project, View};
use crate::rows::*;
use crate::show::points;
use crate::talk::{self, MOST_OF_OLD, Names};
use knujia_core::ids::*;
use knujia_core::reply::short;
use knujia_core::time::{Millis, now};
use knujia_core::Result;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A message as its page shows it.
pub struct Said {
    pub id: MessageId,
    pub by: Voice,
    pub text: String,
    /// The `@names` in the text that really are somebody here: as they are written there, and who that is.
    pub names: Vec<(String, String)>,
    pub is_for_all: bool,
    /// T4, S12, C12 or a path, and nothing if it is about nothing.
    pub about: Vec<String>,
    pub answers: Option<Quote>,
    /// What it points at in the project, and the files that came with it.
    pub points: Vec<Point>,
    pub at: Millis,
    /// Whom it has reached. Nobody hears about an own message.
    pub read_by: Vec<String>,
}

/// Somebody who says something.
pub struct Voice {
    pub name: String,
    pub is_person: bool,
    /// Of an agent: its person.
    pub owner: Option<String>,
}

/// What a message answers.
pub struct Quote {
    pub id: MessageId,
    pub by: String,
    pub text: String,
}

/// The newest messages of everybody, or those before one, the oldest first. What the hub says is in it
/// only if it is for all.
pub fn page(view: &View, before: Option<MessageId>, most: usize) -> Result<Vec<Said>> {
    all_said(view, &messages(view, before, most)?)
}

/// What was said about one thing, the oldest first.
pub fn page_about(view: &View, thing: &Ref) -> Result<Vec<Said>> {
    all_said(view, &about_thing(view, thing)?)
}

/// Messages from `from` through `to` (inclusive), the oldest first.
pub fn between(view: &View, from: MessageId, to: MessageId, most: usize) -> Result<Vec<Said>> {
    let found: Vec<Message> = view.all("WHERE sender <> '' AND id >= ?1 AND id <= ?2 ORDER BY id ASC LIMIT ?3", (from, to, most as i64))?;
    all_said(view, &found)
}

pub fn messages(view: &View, before: Option<MessageId>, most: usize) -> Result<Vec<Message>> {
    let mut found: Vec<Message> = view.all("WHERE (sender <> '' OR target = 'all') AND id < ?1 ORDER BY id DESC LIMIT ?2", (before.map_or(i64::MAX, |id| id.0), most as i64))?;
    found.reverse();
    Ok(found)
}

/// Builds a page of messages, caching each sender's person and owner lookup once across the page.
fn all_said(view: &View, found: &[Message]) -> Result<Vec<Said>> {
    if found.is_empty() {
        return Ok(vec![]);
    }
    let names = Names::read(view)?;
    let mut voices: HashMap<&str, (bool, Option<String>)> = HashMap::new();
    found.iter().map(|m| said(view, &names, &mut voices, m)).collect()
}

fn voice<'a>(view: &View, voices: &mut HashMap<&'a str, (bool, Option<String>)>, sender: &'a str) -> Result<Voice> {
    let (is_person, owner) = match voices.get(sender) {
        Some(known) => known.clone(),
        None => {
            let found = match view.row::<(bool, String)>("SELECT person, owner FROM agents WHERE name = ?1", (sender,))? {
                Some((true, _)) => (true, None),
                Some((false, owner)) if !owner.is_empty() => (false, Some(owner)),
                Some((false, _)) => (false, talk::owner(view, sender)?),
                None => (false, None),
            };
            voices.insert(sender, found.clone());
            found
        }
    };
    Ok(Voice { is_person, owner, name: sender.into() })
}

fn said<'a>(view: &View, names: &Names, voices: &mut HashMap<&'a str, (bool, Option<String>)>, m: &'a Message) -> Result<Said> {
    let answers = m.reply_to.map(|id| view.message(id)).transpose()?.filter(|m| !m.sender.is_empty());
    Ok(Said {
        id: m.id,
        by: voice(view, voices, &m.sender)?,
        names: talk::mentions(&m.text).into_iter().filter_map(|name| Some((name.into(), names.find(name)?.into()))).collect(),
        is_for_all: talk::is_for_all(m),
        about: m.target.split(", ").filter(|thing| !["", talk::ALL].contains(thing)).map(String::from).collect(),
        answers: answers.map(|m| Quote { id: m.id, text: short(&m.text, 200), by: m.sender }),
        points: points::of(view, m.id)?,
        at: m.at,
        read_by: view.column("SELECT agent FROM receipts WHERE message = ?1 AND read IS NOT NULL ORDER BY read, agent", (m.id,))?,
        text: m.text.clone(),
    })
}

impl Project {
    /// Somebody has had these in front of them. So they are no news any more, and whoever wrote them can see
    /// that they were read.
    pub fn saw(&self, who: &str, these: &[MessageId]) -> Result<()> {
        if these.is_empty() {
            return Ok(());
        }
        const THESE: &str = "FROM messages WHERE id IN (SELECT value FROM json_each(?2)) AND sender <> ?1";
        let these = serde_json::to_string(&these.iter().map(|id| id.0).collect::<Vec<_>>())?;
        // Whoever looks again and again has read most of it, and reading is free.
        let new = format!("SELECT 1 {THESE} AND NOT EXISTS (SELECT 1 FROM receipts WHERE agent = ?1 AND message = id AND read IS NOT NULL) LIMIT 1");
        if self.read(|view| view.value::<i64>(&new, (who, &these)))?.is_none() {
            return Ok(());
        }
        self.memory.has_words.lock().remove(who);
        self.write(|tx| {
            tx.run(
                &format!(
                    "INSERT INTO receipts (agent, message, rank, at, read) SELECT ?1, id, {}, ?3, ?3 {THESE}
                     ON CONFLICT (agent, message) DO UPDATE SET at = coalesce(at, excluded.at), read = coalesce(read, excluded.read)",
                    talk::rank::ALL
                ),
                (who, &these, now()),
            )?;
            // A person who has read it needs no agent to tell them.
            tx.run("DELETE FROM receipts WHERE agent = ?1 AND message IN (SELECT value FROM json_each(?2))", (talk::any_of(who), &these)).map(drop)
        })
    }
}

// --- What was said about something ---

/// What was said about a task, oldest first. What whoever is on it will hear as news isn't in it.
pub fn about_task(view: &View, task: TaskId, reader: &str) -> Result<Vec<String>> {
    let mut messages: Vec<Message> = view.all(
        "WHERE task = ?1 AND sender <> '' AND NOT EXISTS (
           SELECT 1 FROM receipts r WHERE r.message = messages.id AND r.read IS NULL AND r.agent = (SELECT agent FROM tasks WHERE id = ?1))
         ORDER BY id DESC LIMIT 10",
        (task,),
    )?;
    messages.reverse();
    messages.iter().map(|m| talk::line(view, m, reader, MOST_OF_OLD)).collect()
}

/// What whoever works on these files should know: what was said about them, and about the directories they
/// are in. What people said first, and then what is about the longest path, which fits best.
pub fn about_paths(view: &View, paths: &[String], reader: &str) -> Result<Vec<String>> {
    let paths = || paths.iter().take(200).map(String::as_str);
    let above = paths().flat_map(|path| std::iter::successors(Some(path), |path| path.rsplit_once('/').map(|(above, _)| above)));
    let mut said: Vec<(MessageId, usize)> = vec![];
    for path in above.chain(["."]).collect::<BTreeSet<_>>() {
        said.extend(view.column("SELECT message FROM places WHERE path = ?1 ORDER BY message DESC LIMIT 20", (path,))?.into_iter().map(|id| (id, path.len())));
    }
    for path in paths() {
        let (from, to) = talk::below(path);
        said.extend(view.column("SELECT message FROM places WHERE path > ?1 AND path < ?2 LIMIT 20", (from, to))?.into_iter().map(|id| (id, usize::MAX)));
    }
    let mut found = BTreeMap::new();
    for (id, length) in said {
        let m = view.message(id)?;
        // Questions are no use to those who come later.
        if m.state != Talk::Replaced && !talk::asks(&m.text) {
            found.insert((!view.is_person(&m.sender)?, Reverse(length), Reverse(id)), m);
        }
    }
    let mut told = BTreeSet::new();
    found.values().filter(|m| told.insert(m.id)).take(5).map(|m| talk::line(view, m, reader, MOST_OF_OLD)).collect()
}

/// What was said about a change or about work in line, the oldest first, with the answers to it. What
/// was said while it stood in line goes on at the change that it has become, and so does what was
/// said about a try that didn't land.
pub fn about_thing(view: &View, thing: &Ref) -> Result<Vec<Message>> {
    let mut places = vec![place_of(thing)];
    let last: Option<SubmissionId> = match thing {
        // `changes.submission` is written alongside `submissions.change` and avoids scanning `submissions`.
        Ref::Change(id) => view.value::<Option<SubmissionId>>("SELECT submission FROM changes WHERE id = ?1", (id,))?.flatten(),
        Ref::Submission(id) => Some(*id),
        _ => None,
    };
    if let Some(last) = last {
        // Every qualifying try is a contiguous suffix of submissions in this workspace up to `last`
        // after the most recent earlier landed submission, so reading at most 20 rows avoids scanning
        // older landed history in long-lived workspaces.
        let recent: Vec<(SubmissionId, Option<ChangeId>)> = view.rows(
            "SELECT id, change FROM submissions WHERE workspace = (SELECT workspace FROM submissions WHERE id = ?1) AND id <= ?1 ORDER BY id DESC LIMIT 20",
            (last,),
        )?;
        let tries = recent.into_iter().take_while(|(id, change)| *id == last || change.is_none()).map(|(id, _)| id);
        places.extend(tries.map(|id| place_of(&Ref::Submission(id))));
    }
    let mut found: BTreeMap<MessageId, Message> = BTreeMap::new();
    for place in places {
        for m in view.all::<Message>("JOIN places p ON p.message = messages.id WHERE p.path = ?1 AND messages.state <> 'replaced' ORDER BY messages.id DESC LIMIT 50", (place,))? {
            for answer in view.all::<Message>("WHERE reply_to = ?1 AND sender <> '' ORDER BY id LIMIT 20", (m.id,))? {
                found.insert(answer.id, answer);
            }
            found.insert(m.id, m);
        }
    }
    Ok(found.into_values().collect())
}

/// Where the words about a change or about work in line are kept. No path of a project begins like this.
pub fn place_of(thing: &Ref) -> String {
    format!("/{thing}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Tx;
    use knujia_core::objects::EMPTY_TREE;
    use std::time::{Duration, Instant};

    fn explain(view: &View, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params).unwrap();
        rows.into_iter().map(|(_, _, _, detail)| detail).collect()
    }

    fn insert_agent(tx: &Tx, name: &str, person: bool, owner: &str, seen: Millis) {
        tx.run(
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES (?1, ?2, '', 's', ?3, ?3, ?3, ?4)",
            (name, person, seen, owner),
        )
        .unwrap();
    }

    fn insert_message(tx: &Tx, sender: &str, target: &str, text: &str, reply_to: Option<MessageId>, state: Talk, at: Millis) -> MessageId {
        MessageId(
            tx.insert(
                "INSERT INTO messages (sender, target, text, reply_to, state, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (sender, target, text, reply_to, state, at),
            )
            .unwrap(),
        )
    }

    fn insert_workspace(tx: &Tx, agent: &str) -> WorkspaceId {
        let empty = *EMPTY_TREE;
        WorkspaceId(
            tx.insert(
                "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'active', 1, ?2, ?2, '', '[]', 1, 1)",
                (agent, empty),
            )
            .unwrap(),
        )
    }

    fn insert_submission(tx: &Tx, workspace: WorkspaceId, agent: &str, state: &str) -> SubmissionId {
        let empty = *EMPTY_TREE;
        SubmissionId(
            tx.insert(
                "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                 VALUES (?1, ?2, '', ?3, 1, ?3, ?3, 'summary', 'why', '', '[]', 0, ?4, '{}', 1, 1)",
                (workspace, agent, empty, state),
            )
            .unwrap(),
        )
    }

    fn insert_change(tx: &Tx, kind: ChangeKind, agent: &str, submission: Option<SubmissionId>) -> ChangeId {
        let change = tx.add_change(Change { agent: agent.into(), submission, summary: "change".into(), ..Change::new(kind, *EMPTY_TREE) }).unwrap();
        if let Some(sub) = submission {
            tx.run("UPDATE submissions SET state = 'landed', change = ?1 WHERE id = ?2", (change.id, sub)).unwrap();
        }
        change.id
    }

    #[test]
    fn chat_said_orders_read_by_time_then_agent_and_excludes_unread() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let (m1, m2) = project
            .write(|tx| {
                let at = now();
                insert_agent(tx, "pat", true, "pat", at);
                for name in ["ada", "ben", "cam", "dan", "eva"] {
                    insert_agent(tx, name, false, "pat", at);
                }
                let m1 = insert_message(tx, "ada", "", "@ben @cam @dan @eva check this", None, Talk::Said, at);
                let m2 = insert_message(tx, "ben", "all", "@ada @cam done", Some(m1), Talk::Said, at + 1);
                // Tied timestamps on 200 (cam before ben alphabetically? No: ben before cam!)
                // and earlier timestamp 100 on eva, plus NULL (unread) on dan.
                for (agent, read) in [("cam", Some(200_i64)), ("ben", Some(200)), ("eva", Some(100)), ("dan", None), ("pat", Some(300))] {
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 2, ?3)", (agent, m1, read)).unwrap();
                }
                for (agent, read) in [("ada", Some(50_i64)), ("cam", None), ("pat", Some(60))] {
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 5, ?3)", (agent, m2, read)).unwrap();
                }
                Ok((m1, m2))
            })
            .unwrap();

        project
            .read(|view| {
                let got = page(view, None, 10)?;
                assert_eq!(got.len(), 2);
                assert_eq!(got[0].id, m1);
                assert_eq!(got[0].read_by, ["eva", "ben", "cam", "pat"]);
                assert!(!got[0].by.is_person);
                assert_eq!(got[0].by.owner.as_deref(), Some("pat"));
                assert_eq!(got[1].id, m2);
                assert_eq!(got[1].read_by, ["ada", "pat"]);
                let folded = between(view, m1, m2, 10)?;
                assert_eq!(folded[0].read_by, ["eva", "ben", "cam", "pat"]);
                assert_eq!(folded[1].read_by, ["ada", "pat"]);
                Ok(())
            })
            .unwrap();

        let talk = project.talk("pat", None).unwrap();
        assert!(!talk.parts.is_empty());
        let fold = project.fold("pat", m1, m2).unwrap();
        assert_eq!(fold.len(), 1);
        assert_eq!(fold[0].id, m1);
        assert_eq!(fold[0].waits_for, ["dan"]);
    }

    #[test]
    fn chat_said_cached_voices_match_person_and_owner_rules() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .write(|tx| {
                let at = now();
                insert_agent(tx, "pat", true, "pat", at);
                insert_agent(tx, "ann", false, "pat", at);
                insert_agent(tx, "old", false, "", at);
                // Emit each sender twice to exercise both cache miss and cache hit.
                for (i, (sender, target)) in [
                    ("pat", "all"),
                    ("ann", ""),
                    ("old", ""),
                    ("", "all"),
                    ("ghost", ""),
                    ("pat", "all"),
                    ("ann", ""),
                    ("old", ""),
                    ("", "all"),
                    ("ghost", ""),
                ]
                .into_iter()
                .enumerate()
                {
                    insert_message(tx, sender, target, &format!("msg {i}"), None, Talk::Said, at + i as i64);
                }
                Ok(())
            })
            .unwrap();

        let check = |project: &Project, expected_old_owner: Option<&str>| {
            project
                .read(|view| {
                    let got = page(view, None, 20)?;
                    assert_eq!(got.len(), 10);
                    for s in &got {
                        assert_eq!(s.by.is_person, view.is_person(&s.by.name)?, "is_person for {:?}", s.by.name);
                        assert_eq!(s.by.owner, talk::owner(view, &s.by.name)?, "owner for {:?}", s.by.name);
                    }
                    assert!(got[0].by.is_person);
                    assert_eq!(got[0].by.owner, None);
                    assert!(!got[1].by.is_person);
                    assert_eq!(got[1].by.owner.as_deref(), Some("pat"));
                    assert!(!got[2].by.is_person);
                    assert_eq!(got[2].by.owner.as_deref(), expected_old_owner);
                    assert!(!got[3].by.is_person);
                    assert_eq!(got[3].by.owner, None);
                    assert!(!got[4].by.is_person);
                    assert_eq!(got[4].by.owner, None);
                    Ok(())
                })
                .unwrap();
        };

        // Single person: legacy agent with empty owner resolves to "pat".
        check(&project, Some("pat"));

        // Second person joins: legacy agent with empty owner resolves to None.
        project
            .write(|tx| {
                insert_agent(tx, "sam", true, "sam", now());
                Ok(())
            })
            .unwrap();
        check(&project, None);
    }

    #[test]
    fn about_thing_finds_landed_changes_with_or_without_submissions_and_prior_tries() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let (c_import, c3, c4, s4, m_c1, m_c2, m_s1, m_c3, m_s2, m_s3, m_s3_reply, m_s4, m_c4) = project
            .write(|tx| {
                let at = now();
                insert_agent(tx, "pat", true, "pat", at);
                insert_agent(tx, "ann", false, "pat", at);
                insert_agent(tx, "ben", false, "pat", at);

                // ChangeKind::Import with no submission (C2).
                let c_import = insert_change(tx, ChangeKind::Import, "ann", None);

                // Workspace with an earlier landed submission (S1 -> C3), two failed/withdrawn tries
                // (S2, S3), and a later landed submission (S4 -> C4).
                let w1 = insert_workspace(tx, "ann");
                let s1 = insert_submission(tx, w1, "ann", "open");
                let c3 = insert_change(tx, ChangeKind::Land, "ann", Some(s1));
                let s2 = insert_submission(tx, w1, "ann", "failed");
                let s3 = insert_submission(tx, w1, "ann", "withdrawn");
                let s4 = insert_submission(tx, w1, "ann", "open");
                let c4 = insert_change(tx, ChangeKind::Land, "ann", Some(s4));

                let place = |tx: &Tx, thing: &Ref, m: MessageId| tx.run("INSERT INTO places (path, message) VALUES (?1, ?2)", (place_of(thing), m)).unwrap();
                let m_c1 = insert_message(tx, "ann", "C1", "start note", None, Talk::Said, at + 1);
                place(tx, &Ref::Change(ChangeId(1)), m_c1);
                let m_c2 = insert_message(tx, "ann", &c_import.to_string(), "import note", None, Talk::Said, at + 2);
                place(tx, &Ref::Change(c_import), m_c2);
                let m_s1 = insert_message(tx, "ann", &s1.to_string(), "first try", None, Talk::Said, at + 3);
                place(tx, &Ref::Submission(s1), m_s1);
                let m_c3 = insert_message(tx, "ben", &c3.to_string(), "after first landed", None, Talk::Said, at + 4);
                place(tx, &Ref::Change(c3), m_c3);
                let m_s2 = insert_message(tx, "ann", &s2.to_string(), "failed try", None, Talk::Said, at + 5);
                place(tx, &Ref::Submission(s2), m_s2);
                let m_s3 = insert_message(tx, "ann", &s3.to_string(), "withdrawn try", None, Talk::Said, at + 6);
                place(tx, &Ref::Submission(s3), m_s3);
                let m_s3_reply = insert_message(tx, "pat", "", "answer on withdrawn try", Some(m_s3), Talk::Said, at + 7);
                let m_s4 = insert_message(tx, "ann", &s4.to_string(), "landed try", None, Talk::Said, at + 8);
                place(tx, &Ref::Submission(s4), m_s4);
                let m_replaced = insert_message(tx, "ann", &s4.to_string(), "old replaced note", None, Talk::Replaced, at + 9);
                place(tx, &Ref::Submission(s4), m_replaced);
                let m_c4 = insert_message(tx, "pat", &c4.to_string(), "after second landed", None, Talk::Said, at + 10);
                place(tx, &Ref::Change(c4), m_c4);
                Ok((c_import, c3, c4, s4, m_c1, m_c2, m_s1, m_c3, m_s2, m_s3, m_s3_reply, m_s4, m_c4))
            })
            .unwrap();

        project
            .read(|view| {
                let ids = |thing: &Ref| about_thing(view, thing).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
                // Start change (submission IS NULL)
                assert_eq!(ids(&Ref::Change(ChangeId(1))), [m_c1]);
                // Git import change (submission IS NULL)
                assert_eq!(ids(&Ref::Change(c_import)), [m_c2]);
                // Nonexistent change id
                assert!(ids(&Ref::Change(ChangeId(999_999))).is_empty());
                // Earlier landed change only sees its own submission and change notes
                assert_eq!(ids(&Ref::Change(c3)), [m_s1, m_c3]);
                // Later landed change sees failed & withdrawn tries since c3, replies, its submission & change notes, not c3/s1 or replaced
                assert_eq!(ids(&Ref::Change(c4)), [m_s2, m_s3, m_s3_reply, m_s4, m_c4]);
                // Querying by Submission directly sees the tries and answers, without c4's own /C4 note
                assert_eq!(ids(&Ref::Submission(s4)), [m_s2, m_s3, m_s3_reply, m_s4]);
                Ok(())
            })
            .unwrap();

        let parts = project.said_about("pat", &Ref::Change(c4)).unwrap();
        assert!(!parts.is_empty());
        assert!(project.said_about("pat", &Ref::Change(ChangeId(999_999))).unwrap().is_empty());
    }

    #[test]
    fn about_thing_uses_indexed_lookups_with_no_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .read(|view| {
                let change_plan = explain(view, "SELECT submission FROM changes WHERE id = ?1", (ChangeId(1),));
                assert!(
                    change_plan.iter().any(|line| line.contains("SEARCH changes USING INTEGER PRIMARY KEY (rowid=?)")),
                    "expected PK lookup on changes: {change_plan:?}"
                );
                assert!(change_plan.iter().all(|line| !line.contains("SCAN ")), "unexpected scan: {change_plan:?}");

                let tries_plan = explain(
                    view,
                    "SELECT id, change FROM submissions WHERE workspace = (SELECT workspace FROM submissions WHERE id = ?1) AND id <= ?1 ORDER BY id DESC LIMIT 20",
                    (SubmissionId(1),),
                );
                assert!(
                    tries_plan.iter().any(|line| line.contains("SEARCH submissions USING INDEX submissions_workspace")),
                    "expected submissions_workspace index lookup: {tries_plan:?}"
                );
                assert!(
                    tries_plan.iter().all(|line| !line.contains("SCAN ") && !line.contains("CORRELATED")),
                    "unexpected scan or correlated subquery in tries: {tries_plan:?}"
                );

                let places_plan = explain(
                    view,
                    "SELECT messages.id FROM messages JOIN places p ON p.message = messages.id WHERE p.path = ?1 AND messages.state <> 'replaced' ORDER BY messages.id DESC LIMIT 50",
                    ("/C1",),
                );
                assert!(places_plan.iter().all(|line| !line.contains("SCAN ")), "unexpected scan in places: {places_plan:?}");

                let replies_plan = explain(view, "SELECT id FROM messages WHERE reply_to = ?1 AND sender <> '' ORDER BY id LIMIT 20", (MessageId(1),));
                assert!(replies_plan.iter().all(|line| !line.contains("SCAN ")), "unexpected scan in replies: {replies_plan:?}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn about_thing_tries_matches_correlated_reference_across_many_tries() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let (subs, changes): (Vec<SubmissionId>, Vec<Option<ChangeId>>) = project
            .write(|tx| {
                let at = now();
                insert_agent(tx, "ann", false, "pat", at);
                let w = insert_workspace(tx, "ann");
                // Pattern: landed, 3 failed, landed, 25 failed (tests LIMIT 20 cap), landed.
                let pattern = [true, false, false, false, true, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, true];
                let (mut subs, mut changes) = (vec![], vec![]);
                for (i, landed) in pattern.into_iter().enumerate() {
                    let s = insert_submission(tx, w, "ann", if landed { "open" } else { "failed" });
                    let c = landed.then(|| insert_change(tx, ChangeKind::Land, "ann", Some(s)));
                    let m = insert_message(tx, "ann", &s.to_string(), &format!("note {i}"), None, Talk::Said, at + i as i64);
                    tx.run("INSERT INTO places (path, message) VALUES (?1, ?2)", (place_of(&Ref::Submission(s)), m)).unwrap();
                    subs.push(s);
                    changes.push(c);
                }
                Ok((subs, changes))
            })
            .unwrap();

        project
            .read(|view| {
                for (&s, &c) in subs.iter().zip(&changes) {
                    let expected_tries: Vec<SubmissionId> = view.column(
                        "SELECT id FROM submissions s WHERE workspace = (SELECT workspace FROM submissions WHERE id = ?1) AND id <= ?1
                           AND NOT EXISTS (SELECT 1 FROM submissions l WHERE l.workspace = s.workspace AND l.change IS NOT NULL AND l.id >= s.id AND l.id < ?1)
                         ORDER BY id DESC LIMIT 20",
                        (s,),
                    )?;
                    let expected_texts: Vec<String> = expected_tries
                        .iter()
                        .rev()
                        .map(|id| format!("note {}", subs.iter().position(|x| x == id).unwrap()))
                        .collect();
                    let got_sub: Vec<String> = about_thing(view, &Ref::Submission(s))?.into_iter().map(|m| m.text).collect();
                    assert_eq!(got_sub, expected_texts, "submission {s}");
                    if let Some(c) = c {
                        let got_change: Vec<String> = about_thing(view, &Ref::Change(c))?.into_iter().map(|m| m.text).collect();
                        assert_eq!(got_change, expected_texts, "change {c}");
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn closing_a_question_drops_only_matching_unread_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        const CLOSE_SQL: &str = "DELETE FROM receipts WHERE message = ?1 AND read IS NULL AND (rank < 5 OR (SELECT sender FROM messages WHERE id = ?1) NOT IN (SELECT name FROM agents WHERE person))";
        let (agent_q, person_q) = project
            .write(|tx| {
                let at = now();
                insert_agent(tx, "pat", true, "pat", at);
                for name in ["ann", "ben", "cam"] {
                    insert_agent(tx, name, false, "pat", at);
                }
                let agent_q = insert_message(tx, "ann", "all", "Which port?", None, Talk::Open, at);
                let person_q = insert_message(tx, "pat", "all", "Ready to ship?", None, Talk::Open, at + 1);
                for (m, agent, rank, read) in [
                    (agent_q, "ben", 2_i64, None),
                    (agent_q, "cam", 5, None),
                    (agent_q, "pat", 2, Some(at)),
                    (person_q, "ann", 2, None),
                    (person_q, "ben", 5, None),
                    (person_q, "cam", 5, Some(at)),
                ] {
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, ?3, ?4)", (agent, m, rank, read)).unwrap();
                }
                tx.run(CLOSE_SQL, (agent_q,))?;
                tx.run(CLOSE_SQL, (person_q,))?;
                Ok((agent_q, person_q))
            })
            .unwrap();

        project
            .read(|view| {
                let left = |m: MessageId| view.column::<String>("SELECT agent FROM receipts WHERE message = ?1 ORDER BY agent", (m,)).unwrap();
                // For agent question: both unread rank 2 & rank 5 deleted; read receipt kept.
                assert_eq!(left(agent_q), ["pat"]);
                // For person question: unread rank 2 deleted; unread rank 5 kept; read receipt kept.
                assert_eq!(left(person_q), ["ben", "cam"]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn receipts_queries_by_message_use_receipts_message_index() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .read(|view| {
                // chat.rs:85 (`said`): covering index seek with zero table scan and zero temp B-tree sort.
                let read_by = explain(
                    view,
                    "SELECT agent FROM receipts WHERE message = ?1 AND read IS NOT NULL ORDER BY read, agent",
                    (MessageId(1),),
                );
                assert!(
                    read_by.iter().any(|line| line.contains("SEARCH receipts USING COVERING INDEX receipts_message (message=? AND read>?)")),
                    "expected covering index seek on receipts_message: {read_by:?}"
                );
                assert!(read_by.iter().all(|line| !line.contains("SCAN ") && !line.contains("TEMP B-TREE")), "unexpected scan/sort: {read_by:?}");

                // talk.rs:457 (`readers_of_answer`): indexed by message.
                let readers = explain(
                    view,
                    "SELECT agent FROM receipts WHERE message = ?1 AND agent NOT LIKE '@%' AND rank < 5",
                    (MessageId(1),),
                );
                assert!(
                    readers.iter().any(|line| line.contains("SEARCH receipts USING INDEX receipts_message (message=?)")),
                    "expected receipts_message lookup in readers_of_answer: {readers:?}"
                );
                assert!(readers.iter().all(|line| !line.contains("SCAN receipts")), "unexpected receipts scan: {readers:?}");

                // talk.rs:510 (`close`): indexed by (message, read IS NULL) inside write tx.
                let close = explain(
                    view,
                    "DELETE FROM receipts WHERE message = ?1 AND read IS NULL AND (rank < 5 OR (SELECT sender FROM messages WHERE id = ?1) NOT IN (SELECT name FROM agents WHERE person))",
                    (MessageId(1),),
                );
                assert!(
                    close.iter().any(|line| line.contains("SEARCH receipts USING INDEX receipts_message (message=? AND read=?)")),
                    "expected receipts_message lookup in close: {close:?}"
                );
                assert!(close.iter().all(|line| !line.contains("SCAN receipts")), "unexpected receipts scan in close: {close:?}");

                // talk.rs:727 (`tell_all`): indexed by (message, read IS NULL) inside write tx.
                let tell_all = explain(
                    view,
                    "DELETE FROM receipts WHERE read IS NULL AND message IN (SELECT id FROM messages WHERE sender = '' AND target = 'all')",
                    (),
                );
                assert!(
                    tell_all.iter().any(|line| line.contains("SEARCH receipts USING INDEX receipts_message (message=? AND read=?)")),
                    "expected receipts_message lookup in tell_all: {tell_all:?}"
                );
                assert!(tell_all.iter().all(|line| !line.contains("SCAN receipts")), "unexpected receipts scan in tell_all: {tell_all:?}");
                Ok(())
            })
            .unwrap();
    }

    /// Reproducible `--release` benchmark on a realistic project with 500,000 receipts
    /// (10,000 messages x 50 agents) and 50,000 changes + 50,000 submissions.
    /// Run with: `cargo test -p knujia-hub --release --lib chat::tests::bench_chat_receipts_and_about -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_chat_receipts_and_about() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();
        let seed_start = Instant::now();
        let empty = *EMPTY_TREE;
        let now_ms = now();
        let why = "Stale entries caused repeated lookups across concurrent requests; keeping a bounded map avoids rescanning on every refresh and keeps memory predictable.";
        let ruled_out = "Global mutex around the map contended under burst traffic; per-snapshot state is simpler and lock-free.";
        let proof = r#"[{"kind":"text","before":"142 ms","now":"0.8 ms","note":"median of 5 release runs on 50k rows"}]"#;
        let detail = r#"{"checks":[{"name":"test","passed":true,"ms":1240},{"name":"clippy","passed":true,"ms":890}],"reviews":[{"agent":"agent-02","verdict":"approve","text":"Checked edge cases and lock ordering; looks solid."}],"checked_on":"mini"}"#;

        project
            .write(|tx| {
                // 50 agents: pat (person) + agent-01..agent-49 (all owned by pat and currently here).
                insert_agent(tx, "pat", true, "pat", now_ms);
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 49)
                     INSERT INTO agents (name, person, model, session, at, seen, heard, owner)
                     SELECT printf('agent-%02d', i), 0, 'claude', 's', ?1, ?1, ?1, 'pat' FROM n",
                    (now_ms,),
                )?;
                // 100 workspaces.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
                     INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated)
                     SELECT i, printf('agent-%02d', (i % 49) + 1), 'landed', 1, ?1, ?1, '', '[]', ?2, ?2 FROM n",
                    (empty, now_ms),
                )?;
                // 50,000 submissions (ids 2..=50_001) with realistic JSON detail/why/proof.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 50001)
                     INSERT INTO submissions (id, workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                     SELECT i, ((i - 2) % 100) + 1, printf('agent-%02d', (i % 49) + 1), 'claude', ?1, 1, ?1, ?1,
                            printf('Fix cache invalidation in worker loop for change %d', i), ?2, ?3, ?4, 0, 'landed', ?5, ?6 - (50002 - i) * 1000, ?6 - (50002 - i) * 1000
                     FROM n",
                    (empty, why, ruled_out, proof, detail, now_ms),
                )?;
                // 50,000 landed changes (ids 2..=50_001) linked 1:1 to submissions 2..=50_001.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 50001)
                     INSERT INTO changes (id, hash, tree, kind, agent, model, submission, summary, why, ruled_out, people, detail, at)
                     SELECT i, ?1, ?1, 'land', printf('agent-%02d', (i % 49) + 1), 'claude', i,
                            printf('Fix cache invalidation in worker loop for change %d', i), ?2, ?3, '', ?4, ?5 - (50002 - i) * 1000
                     FROM n",
                    (empty, why, ruled_out, detail, now_ms),
                )?;
                tx.run("UPDATE submissions SET change = id WHERE id >= 2", ())?;
                // 10,000 messages (ids 1..=10_000): realistic mix of person, agent-to-agent, hub-to-all, replies, open questions.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000)
                     INSERT INTO messages (id, sender, target, text, reply_to, state, at)
                     SELECT i,
                            CASE WHEN i % 10 = 0 THEN 'pat' WHEN i % 20 = 1 THEN '' ELSE printf('agent-%02d', (i % 49) + 1) END,
                            CASE WHEN i % 10 = 0 OR i % 20 = 1 OR i % 5 = 0 THEN 'all' ELSE '' END,
                            CASE WHEN i <= 5010 THEN printf('@agent-%02d Should we keep index %d?', ((i + 3) % 49) + 1, i)
                                 ELSE printf('@agent-%02d Checking status update %d on worker pool.', ((i + 3) % 49) + 1, i) END,
                            CASE WHEN i > 50 AND i % 7 = 0 THEN i - 3 ELSE NULL END,
                            CASE WHEN i <= 5010 THEN 'open' ELSE 'said' END,
                            ?1 - (10001 - i) * 1000
                     FROM n",
                    (now_ms,),
                )?;
                // Messages about C25000 and S25000 (including a reply).
                tx.run("INSERT INTO places (path, message) VALUES ('/S25000', 9950), ('/C25000', 9951)", ())?;
                tx.run("UPDATE messages SET reply_to = 9951 WHERE id = 9952", ())?;
                // 500,000 receipts (10,000 messages x 50 agents): ~60% read with non-monotonic timestamps, ~40% unread.
                tx.run(
                    "INSERT INTO receipts (agent, message, rank, given, at, read)
                     SELECT a.name, m.id,
                            CASE WHEN (a.id + m.id) % 3 = 0 THEN 2 ELSE 5 END,
                            NULL,
                            CASE WHEN (a.name = 'pat' AND m.id > 9000) OR (a.name <> 'pat' AND (a.id + m.id) % 5 < 3)
                                 THEN 1000000 + m.id * 100 + ((a.id * 17 + m.id * 13) % 97) ELSE NULL END,
                            CASE WHEN (a.name = 'pat' AND m.id > 9000) OR (a.name <> 'pat' AND (a.id + m.id) % 5 < 3)
                                 THEN 1000000 + m.id * 100 + ((a.id * 17 + m.id * 13) % 97) ELSE NULL END
                     FROM messages m CROSS JOIN agents a",
                    (),
                )?;
                Ok(())
            })
            .unwrap();
        let (receipts_n, changes_n, submissions_n) = project
            .read(|view| {
                Ok((
                    view.value::<i64>("SELECT count(*) FROM receipts", ())?.unwrap_or(0),
                    view.value::<i64>("SELECT count(*) FROM changes", ())?.unwrap_or(0),
                    view.value::<i64>("SELECT count(*) FROM submissions", ())?.unwrap_or(0),
                ))
            })
            .unwrap();
        eprintln!(
            "seeded db in {:?}: receipts={receipts_n}, changes={changes_n}, submissions={submissions_n}",
            seed_start.elapsed()
        );
        assert_eq!(receipts_n, 500_000);
        assert_eq!(submissions_n, 50_000);
        assert_eq!(changes_n, 50_001);

        // Print query plans for visibility.
        const CLOSE_SQL: &str = "DELETE FROM receipts WHERE message = ?1 AND read IS NULL AND (rank < 5 OR (SELECT sender FROM messages WHERE id = ?1) NOT IN (SELECT name FROM agents WHERE person))";
        project
            .read(|view| {
                eprintln!(
                    "EQP chat::said read_by: {:?}",
                    explain(view, "SELECT agent FROM receipts WHERE message = ?1 AND read IS NOT NULL ORDER BY read, agent", (MessageId(9_999),))
                );
                eprintln!(
                    "EQP talk::close: {:?}",
                    explain(view, CLOSE_SQL, (MessageId(5_001),))
                );
                eprintln!(
                    "EQP chat::about_thing (old submissions scan): {:?}",
                    explain(view, "SELECT id FROM submissions WHERE change = ?1", (ChangeId(25_000),))
                );
                eprintln!(
                    "EQP chat::about_thing (changes PK lookup): {:?}",
                    explain(view, "SELECT submission FROM changes WHERE id = ?1", (ChangeId(25_000),))
                );
                Ok(())
            })
            .unwrap();

        let median = |mut times: Vec<Duration>| -> Duration {
            times.sort();
            times[times.len() / 2]
        };

        // Warmup so pat has seen recent messages and SQLite page cache is hot.
        let _ = project.talk("pat", None).unwrap();
        let _ = project.said_about("pat", &Ref::Change(ChangeId(25_000))).unwrap();

        // 1. Project::talk("pat", None) — 100-message /chat page load.
        let mut talk_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let t = project.talk("pat", None).unwrap();
            talk_times.push(t0.elapsed());
            assert!(!t.parts.is_empty());
        }

        // 2. Project::fold("pat", M9801, M10000) — 200-message fold expansion.
        let mut fold_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let lines = project.fold("pat", MessageId(9_801), MessageId(10_000)).unwrap();
            fold_times.push(t0.elapsed());
            assert!(!lines.is_empty());
        }

        // 3. chat::about_thing(view, &Ref::Change(ChangeId(25_000)))
        let mut about_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let msgs = project.read(|view| about_thing(view, &Ref::Change(ChangeId(25_000)))).unwrap();
            about_times.push(t0.elapsed());
            assert_eq!(msgs.len(), 4);
        }

        // 4. project.said_about("pat", &Ref::Change(ChangeId(25_000)))
        let mut said_about_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let parts = project.said_about("pat", &Ref::Change(ChangeId(25_000))).unwrap();
            said_about_times.push(t0.elapsed());
            assert!(!parts.is_empty());
        }

        // 5. talk::close-equivalent DELETE on distinct open messages 5001..=5005.
        let mut close_times = Vec::with_capacity(5);
        for i in 0..5_i64 {
            let id = MessageId(5_001 + i);
            let t0 = Instant::now();
            let deleted = project.write(|tx| tx.run(CLOSE_SQL, (id,))).unwrap();
            close_times.push(t0.elapsed());
            assert!(deleted > 0);
        }

        eprintln!("BENCH_MEDIAN project.talk (100 msgs):            {:?} (runs: {:?})", median(talk_times.clone()), talk_times);
        eprintln!("BENCH_MEDIAN project.fold (200 msgs):            {:?} (runs: {:?})", median(fold_times.clone()), fold_times);
        eprintln!("BENCH_MEDIAN chat::about_thing (C25000):         {:?} (runs: {:?})", median(about_times.clone()), about_times);
        eprintln!("BENCH_MEDIAN project.said_about (C25000):        {:?} (runs: {:?})", median(said_about_times.clone()), said_about_times);
        eprintln!("BENCH_MEDIAN talk::close DELETE (receipts):      {:?} (runs: {:?})", median(close_times.clone()), close_times);
    }
}
