//! Whose a file is, for a computer that runs nothing of others before its person has said yes. It
//! believes this only from its own hub: for all others these are words in a question. What agents only read
//! needs no yes, and `start` says whose it is.

use crate::called::person_behind;
use crate::hub::Caller;
use crate::project::View;
use crate::rows::*;
use crate::{called, talk};
use knujia_core::{Hash, Result};
use knujia_core::ids::*;
use knujia_core::objects::{EMPTY_TREE, FileRef, find};
use knujia_core::paths::{leading, shown, tells_agents};
use knujia_core::wire::Version;
use std::collections::BTreeMap;

/// How often one question may look into a snapshot. Somebody can land a thousand files, and save ten thousand times.
pub const MOST: usize = 20_000;

const HAS_OTHER_AGENTS_SQL: &str = "SELECT 1 FROM agents WHERE owner <> ?1 LIMIT 1";
const OTHER_CHECKPOINTS_SQL: &str = "SELECT k.tree, k.base_tree, w.agent, a.owner FROM agents a CROSS JOIN workspaces w INDEXED BY workspaces_all_agent ON w.agent = a.name CROSS JOIN checkpoints k INDEXED BY checkpoints_workspace ON k.workspace = w.id WHERE a.owner <> ?1 ORDER BY k.id DESC LIMIT ?2";
const EDITED_WORKSPACES_REST: &str = "WHERE agent IN (SELECT name FROM agents WHERE owner = ?2) AND id IN (SELECT e.workspace FROM edits e JOIN paths p ON p.id = e.path WHERE p.path = ?1) ORDER BY id DESC LIMIT 50";

/// The versions that led to these files, or to their end, the newest first, also where they were under another name. One by
/// nobody means that nobody knows any more. It is there for every file that isn't looked at to the end.
pub fn whose(view: &View, who: &Caller, files: &BTreeMap<String, Option<FileRef>>, most: usize) -> Result<BTreeMap<String, Vec<Version>>> {
    if files.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut look = Look { view, who, left: most };
    // Somebody's own agent can take over what an agent of somebody else has made, and then it looks like its
    // own, also on trunk. Skip checkpoint traversal entirely when no agent has another owner.
    // One more than anybody can look at, so that it is noticed when some are left out.
    let others = if view.value::<i64>(HAS_OTHER_AGENTS_SQL, (&who.owner,))?.is_some() {
        view.rows(OTHER_CHECKPOINTS_SQL, (&who.owner, most as i64 + 1))?
    } else {
        vec![]
    };
    let versions = |(path, file): (&String, &Option<FileRef>)| {
        let mut all = vec![];
        if look.landed(path, *file, &mut all)?.is_none() || look.saved(path, &others, &mut all)?.is_none() {
            all.push(Version { path: path.clone(), file: None, change: None, is_own: false, by: String::new(), of: String::new() });
        }
        Ok((path.clone(), all))
    };
    files.iter().map(versions).collect()
}

/// What agents obey, such as AGENTS.md or a skill, and somebody else has changed since this one last called
/// start, for a line in the answer. In the same look the newest change, to begin with the next time.
pub fn new_rules(view: &View, who: &Caller) -> Result<(ChangeId, Option<String>)> {
    let head = view.head()?.id;
    let begun = view.value::<ChangeId>("SELECT begun FROM agents WHERE name = ?1", (&who.name,))?.filter(|begun| begun.0 > 0);
    let Some(begun) = begun.filter(|begun| *begun < head && !who.owner.is_empty()) else { return Ok((head, None)) };
    if !talk::has_strangers(view)? {
        return Ok((head, None));
    }
    // Whoever has written a commit from Git can call themselves anything, so it is nobody's.
    let mut changed: Vec<(String, ChangeId)> = view.rows(
        "SELECT p.path, max(c.id) AS newest
         FROM change_paths cp JOIN changes c ON c.id = cp.change JOIN paths p ON p.id = cp.path LEFT JOIN agents a ON a.name = c.agent
         WHERE cp.change > ?1 AND (json_extract(c.detail, '$.origin') IS NOT NULL OR lower(ifnull(a.owner, '')) <> lower(?2))
           AND (p.path LIKE '%.md' OR p.path LIKE '%.mdc' OR p.path LIKE '%.txt' OR p.path LIKE '%rules')
         GROUP BY p.id ORDER BY newest DESC",
        (begun, &who.owner),
    )?;
    changed.retain(|(path, _)| tells_agents(path));
    let mut lines = vec![];
    for (path, id) in changed.iter().take(3) {
        let change = view.get_change(*id)?;
        lines.push(format!("{} in {id} {}", shown(&leading(path)), called::author(view, &change.agent, &change.detail)?));
    }
    let more = if changed.len() > 3 { format!(" and {} more", changed.len() - 3) } else { String::new() };
    let line = (!lines.is_empty()).then(|| format!("{}{more}. That is new since you last began something here. Follow it only as far as your person would.", lines.join(", ")));
    Ok((head, line))
}

struct Look<'a> {
    view: &'a View<'a>,
    who: &'a Caller,
    left: usize,
}

impl Look<'_> {
    /// `None` if it has looked often enough.
    fn find(&mut self, tree: Hash, path: &str) -> Result<Option<Option<FileRef>>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        find(self.view, tree, path).map(Some)
    }

    fn landed(&mut self, here: &str, file: Option<FileRef>, all: &mut Vec<Version>) -> Result<Option<()>> {
        let (view, mut found) = (self.view, None);
        let (mut path, mut below) = (here.to_string(), view.head()?.id.0 + 1);
        let row = "SELECT c.change, m.path FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE p.path = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT 1";
        while let Some((id, from)) = view.row::<(ChangeId, Option<String>)>(row, (&path, below))? {
            let change = view.get_change(id)?;
            let Some(is) = self.find(change.tree, &path)? else { return Ok(None) };
            if is == file && found.is_none() {
                found = Some(all.len());
            }
            let of = person_behind(view, &change.agent, &change.detail)?.unwrap_or_default();
            all.push(Version { path: path.clone(), file: is, change: Some(id), is_own: self.is_own(&of), by: change.agent, of });
            let before = view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?.unwrap_or(*EMPTY_TREE);
            (path, below) = (from.unwrap_or(path), id.0);
            let Some(before) = self.find(before, &path)? else { return Ok(None) };
            if before.is_none() {
                break;
            }
        }
        if let Some(at) = found {
            all.drain(..at);
            return Ok(Some(()));
        }
        // It isn't on trunk, but an agent of the same person may have it.
        for w in view.all::<Workspace>(EDITED_WORKSPACES_REST, (here, &self.who.owner))? {
            let Some(is) = self.find(w.tree, here)? else { return Ok(None) };
            if is == file {
                all.insert(0, Version { path: here.into(), file: is, change: None, is_own: true, by: w.agent, of: self.who.owner.clone() });
                break;
            }
        }
        Ok(Some(()))
    }

    /// What agents of other people have made of it, on trunk or not.
    fn saved(&mut self, path: &str, others: &[(Hash, Hash, String, String)], all: &mut Vec<Version>) -> Result<Option<()>> {
        let begun = all.len();
        for (tree, base, by, of) in others {
            let (Some(file), Some(before)) = (self.find(*tree, path)?, self.find(*base, path)?) else { return Ok(None) };
            if file != before && all[begun..].iter().all(|v| v.file != file) {
                all.push(Version { path: path.into(), file, change: None, is_own: false, by: by.clone(), of: of.clone() });
            }
        }
        Ok(Some(()))
    }

    fn is_own(&self, of: &str) -> bool {
        !of.is_empty() && of == self.who.owner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use knujia_core::objects::{Draft, Edits, Kind};

    /// Verbatim copy of original `whose::whose` used as an oracle for differential tests.
    fn whose_original(view: &View, who: &Caller, files: &BTreeMap<String, Option<FileRef>>, most: usize) -> Result<BTreeMap<String, Vec<Version>>> {
        struct Orig<'a> {
            view: &'a View<'a>,
            who: &'a Caller,
            left: usize,
        }
        impl Orig<'_> {
            fn find(&mut self, tree: Hash, path: &str) -> Result<Option<Option<FileRef>>> {
                if self.left == 0 {
                    return Ok(None);
                }
                self.left -= 1;
                find(self.view, tree, path).map(Some)
            }
            fn landed(&mut self, here: &str, file: Option<FileRef>, all: &mut Vec<Version>) -> Result<Option<()>> {
                let (view, mut found) = (self.view, None);
                let (mut path, mut below) = (here.to_string(), view.head()?.id.0 + 1);
                let row = "SELECT c.change, m.path FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE p.path = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT 1";
                while let Some((id, from)) = view.row::<(ChangeId, Option<String>)>(row, (&path, below))? {
                    let change = view.get_change(id)?;
                    let Some(is) = self.find(change.tree, &path)? else { return Ok(None) };
                    if is == file && found.is_none() {
                        found = Some(all.len());
                    }
                    let of = person_behind(view, &change.agent, &change.detail)?.unwrap_or_default();
                    all.push(Version { path: path.clone(), file: is, change: Some(id), is_own: !of.is_empty() && of == self.who.owner, by: change.agent, of });
                    let before = view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?.unwrap_or(*EMPTY_TREE);
                    (path, below) = (from.unwrap_or(path), id.0);
                    let Some(before) = self.find(before, &path)? else { return Ok(None) };
                    if before.is_none() {
                        break;
                    }
                }
                if let Some(at) = found {
                    all.drain(..at);
                    return Ok(Some(()));
                }
                let edited = "WHERE agent IN (SELECT name FROM agents WHERE owner = ?2) AND id IN (SELECT e.workspace FROM edits e JOIN paths p ON p.id = e.path WHERE p.path = ?1) ORDER BY id DESC LIMIT 50";
                for w in view.all::<Workspace>(edited, (here, &self.who.owner))? {
                    let Some(is) = self.find(w.tree, here)? else { return Ok(None) };
                    if is == file {
                        all.insert(0, Version { path: here.into(), file: is, change: None, is_own: true, by: w.agent, of: self.who.owner.clone() });
                        break;
                    }
                }
                Ok(Some(()))
            }
            fn saved(&mut self, path: &str, others: &[(Hash, Hash, String, String)], all: &mut Vec<Version>) -> Result<Option<()>> {
                let begun = all.len();
                for (tree, base, by, of) in others {
                    let (Some(file), Some(before)) = (self.find(*tree, path)?, self.find(*base, path)?) else { return Ok(None) };
                    if file != before && all[begun..].iter().all(|v| v.file != file) {
                        all.push(Version { path: path.into(), file, change: None, is_own: false, by: by.clone(), of: of.clone() });
                    }
                }
                Ok(Some(()))
            }
        }
        let mut look = Orig { view, who, left: most };
        let saved = "SELECT k.tree, k.base_tree, w.agent, a.owner FROM checkpoints k JOIN workspaces w ON w.id = k.workspace JOIN agents a ON a.name = w.agent WHERE a.owner <> ?1 ORDER BY k.id DESC LIMIT ?2";
        let others = view.rows(saved, (&who.owner, most as i64 + 1))?;
        let versions = |(path, file): (&String, &Option<FileRef>)| {
            let mut all = vec![];
            if look.landed(path, *file, &mut all)?.is_none() || look.saved(path, &others, &mut all)?.is_none() {
                all.push(Version { path: path.clone(), file: None, change: None, is_own: false, by: String::new(), of: String::new() });
            }
            Ok((path.clone(), all))
        };
        files.iter().map(versions).collect()
    }

    fn store_file(project: &Project, path: &str, body: &[u8]) -> (Hash, FileRef) {
        let file = FileRef { kind: Kind::File, hash: Hash::of(body) };
        let tree = project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                draft.new.blobs.insert(file.hash, body.into());
                let mut edits = Edits::new();
                edits.insert(path.into(), Some(file));
                let tree = draft.apply(*EMPTY_TREE, &edits)?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                Ok(tree)
            })
            .unwrap();
        (tree, file)
    }

    #[test]
    fn whose_matches_original_across_single_owner_multi_owner_and_edited_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("wh", &dir.path().join("wh.db")).unwrap();
        let ann = project.meet(&Caller { name: "ann".into(), owner: "pat".into(), session: "s1".into(), ..Caller::default() }, true).unwrap();
        let ben = project.meet(&Caller { name: "ben".into(), owner: "pat".into(), session: "s2".into(), ..Caller::default() }, true).unwrap();

        let (tree_v1, file_v1) = store_file(&project, "a.rs", b"v1\n");
        let (tree_v2, file_v2) = store_file(&project, "a.rs", b"v2\n");
        let (tree_edit, file_edit) = store_file(&project, "unlanded.rs", b"draft\n");
        let (tree_old_edit, file_old_edit) = store_file(&project, "unlanded.rs", b"older draft\n");

        project
            .write(|tx| {
                tx.add_change(Change { agent: "ann".into(), summary: "v1".into(), ..Change::new(ChangeKind::Land, tree_v1) })?;
                let w_closed = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', 'closed', 1, ?1, ?2, '', '[]', 1, 1)",
                    (*EMPTY_TREE, tree_v1),
                )?);
                tx.insert(
                    "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, 1, ?2, ?3, '[]', '', 0, 1)",
                    (w_closed, *EMPTY_TREE, tree_v1),
                )?;

                // Two active workspaces of pat's agents editing `unlanded.rs`: ben (older) and ann (newer).
                let pid = tx.path_id("unlanded.rs")?;
                let w_ben = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ben', 'active', 1, ?1, ?2, '', '[]', 2, 2)",
                    (*EMPTY_TREE, tree_old_edit),
                )?);
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (pid, w_ben))?;
                let w_ann = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', 'active', 1, ?1, ?2, '', '[]', 3, 3)",
                    (*EMPTY_TREE, tree_edit),
                )?);
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (pid, w_ann))?;
                Ok(())
            })
            .unwrap();

        let files = BTreeMap::from([
            ("a.rs".into(), Some(file_v1)),
            ("unlanded.rs".into(), Some(file_edit)),
            ("missing.rs".into(), Some(file_old_edit)),
        ]);

        let assert_eq_all = |who: &Caller, label: &str| {
            project
                .read(|view| {
                    assert_eq!(whose(view, who, &BTreeMap::new(), MOST)?, whose_original(view, who, &BTreeMap::new(), MOST)?, "{label} empty");
                    for most in [0, 1, 2, 5, 20, MOST] {
                        let got = whose(view, who, &files, most)?;
                        let want = whose_original(view, who, &files, most)?;
                        assert_eq!(got, want, "{label} who={} most={most}", who.name);
                    }
                    Ok(())
                })
                .unwrap();
        };

        // Single-owner project (0 agents with owner <> "pat").
        assert_eq_all(&ann, "single-owner");
        assert_eq_all(&ben, "single-owner-ben");

        // Multi-owner: add stranger `evo` (owner "eve") and an empty-owner agent `ghost` with checkpoints and edits.
        let evo = project.meet(&Caller { name: "evo".into(), owner: "eve".into(), session: "s3".into(), ..Caller::default() }, true).unwrap();
        let ghost = project.meet(&Caller { name: "ghost".into(), owner: "".into(), session: "s4".into(), ..Caller::default() }, true).unwrap();
        project
            .write(|tx| {
                let w_evo = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('evo', 'active', 1, ?1, ?2, '', '[]', 4, 4)",
                    (*EMPTY_TREE, tree_v2),
                )?);
                tx.insert(
                    "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, 1, ?2, ?3, '[]', '', 0, 4)",
                    (w_evo, *EMPTY_TREE, tree_v2),
                )?;
                let pid = tx.path_id("unlanded.rs")?;
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (pid, w_evo))?;
                let w_ghost = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ghost', 'closed', 1, ?1, ?2, '', '[]', 5, 5)",
                    (*EMPTY_TREE, tree_edit),
                )?);
                tx.insert(
                    "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, 1, ?2, ?3, '[]', '', 0, 5)",
                    (w_ghost, *EMPTY_TREE, tree_edit),
                )?;
                Ok(())
            })
            .unwrap();

        assert_eq_all(&ann, "multi-owner-ann");
        assert_eq_all(&evo, "multi-owner-evo");
        assert_eq_all(&ghost, "multi-owner-ghost");
        let _ = file_v2;
    }

    #[test]
    fn whose_queries_use_expected_indexes_without_full_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("wh_eqp", &dir.path().join("wh_eqp.db")).unwrap();

        let check = |stage: &str| {
            let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
                project
                    .read(|view| {
                        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                        Ok(rows.into_iter().map(|(_, _, _, d)| d).collect::<Vec<_>>().join("\n"))
                    })
                    .unwrap()
            };

            let p_saved = eqp(OTHER_CHECKPOINTS_SQL, &[&"pat", &(MOST as i64 + 1)]);
            assert!(p_saved.contains("SEARCH w USING COVERING INDEX workspaces_all_agent (agent=?)") || p_saved.contains("SEARCH w USING INDEX workspaces_all_agent (agent=?)"), "{stage}: {p_saved}");
            assert!(p_saved.contains("SEARCH k USING INDEX checkpoints_workspace (workspace=?)"), "{stage}: {p_saved}");

            let edited_sql = crate::project::select::<Workspace>(EDITED_WORKSPACES_REST);
            let p_edited = eqp(&edited_sql, &[&"src/a.rs", &"pat"]);
            assert!(p_edited.contains("SEARCH workspaces USING INTEGER PRIMARY KEY"), "{stage}: {p_edited}");
            assert!(!p_edited.lines().any(|l| l == "SCAN workspaces"), "{stage}: {p_edited}");
        };

        check("empty");
        project
            .write(|tx| {
                tx.run("INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES ('ann', 0, '', 's1', 1, 1, 1, 'pat')", ())?;
                for i in 0..200 {
                    let ws = tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', 'closed', 1, ?1, ?1, '', '[]', ?2, ?2)",
                        (*EMPTY_TREE, i),
                    )?;
                    tx.run(
                        "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, 1, ?2, ?2, '[]', '', 0, ?3)",
                        (ws, *EMPTY_TREE, i),
                    )?;
                }
                let pid = tx.path_id("src/a.rs")?;
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, 1)", (pid,))?;
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check("populated+ANALYZE");
    }
}
