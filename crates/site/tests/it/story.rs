//! A hub with a night's work in it, as a team would have left it.

use knujia_core::commands::Call;
use knujia_core::ids::*;
use knujia_core::objects::{Draft, EMPTY_TREE, Entry, FileRef, Kind, NewObjects, Node, Tree};
use knujia_core::time::{Millis, now};
use knujia_core::Hash;
use knujia_hub::{Caller, Hub, Project};
use knujia_hub::rows::{Change, ChangeKind, Json};
use serde_json::{Value, json};
use std::sync::Arc;

pub const HOUR: Millis = 3_600_000;

pub struct Story {
    pub project: Arc<Project>,
}

pub fn ben() -> Caller {
    Caller { name: "ben".into(), owner: "ben".into(), person: true, ..Caller::default() }
}

impl Story {
    pub fn new(hub: &Hub, name: &str, team: &[&str]) -> Story {
        let project = hub.create(name).unwrap();
        project.meet(&ben(), true).unwrap();
        for name in team {
            project.meet(&Caller { name: (*name).into(), model: "m".into(), ..Caller::default() }, true).unwrap();
        }
        Story { project }
    }

    pub fn sql(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
        self.project.write(|tx| if sql.starts_with("INSERT") { tx.insert(sql, params) } else { tx.run(sql, params).map(|n| n as i64) }).unwrap()
    }

    pub fn blob(&self, data: &[u8], kind: &str) -> Value {
        let mut new = NewObjects::default();
        let hash = Hash::of(data);
        new.blobs.insert(hash, data.into());
        self.project.write(|tx| tx.put(&tx.pack(new)?)).unwrap();
        json!({ "blob": hash, "type": kind })
    }

    /// A state of the project with this one file in it.
    pub fn tree(&self, name: &str, data: &[u8]) -> Hash {
        let mut new = NewObjects::default();
        let hash = Hash::of(data);
        new.blobs.insert(hash, data.into());
        let tree = Tree::new(vec![Entry { name: name.into(), node: Node::File(FileRef { kind: Kind::File, hash }) }]);
        let root = tree.hash();
        new.trees.insert(root, Arc::new(tree));
        self.project.write(|tx| tx.put(&tx.pack(new)?)).unwrap();
        root
    }

    /// Puts these files into the project, by path. A `.env` is sealed.
    pub fn holds(&self, files: &[(&str, &[u8])]) -> ChangeId {
        self.project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                let edits = files.iter().map(|(path, data)| (path.to_string(), Some(FileRef { kind: if path.ends_with(".env") { Kind::Sealed } else { Kind::File }, hash: draft.put_blob(*data) }))).collect();
                let tree = draft.apply(tx.head()?.tree, &edits)?.tree;
                let new = draft.new;
                tx.put(&tx.pack(new)?)?;
                let id = tx.add_change(Change { agent: "opus-1".into(), summary: "It has files".into(), why: "They asked for it.".into(), ..Change::new(ChangeKind::Land, tree) })?.id;
                // Counted later, so a test can still say whose agent that is.
                tx.run("UPDATE changes SET files = NULL WHERE id = ?1", (id,))?;
                Ok(id)
            })
            .unwrap()
    }

    /// `says` is its title, and what else there is to say in the next lines.
    pub fn made(&self, who: &str, says: &str, proof: Value, at: Millis) -> ChangeId {
        let detail = json!({ "proof": if proof.is_null() { json!([]) } else { json!([proof]) } }).as_object().cloned().unwrap();
        let new = Change { agent: who.into(), summary: says.into(), why: "They asked for it.".into(), detail: Json(detail), at, ..Change::new(ChangeKind::Land, *EMPTY_TREE) };
        self.project.write(|tx| Ok(tx.add_change(new)?.id)).unwrap()
    }

    pub fn task(&self, title: &str) -> TaskId {
        TaskId(self.sql("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES (?1, '', 1, 'open', 'ben', '', ?2, ?2)", &[&title, &(now() - 20 * HOUR)]))
    }

    /// Somebody says it in the chat. `to` is a name, a message, or nothing.
    pub fn say(&self, who: &str, to: &str, text: &str) {
        let who = if who == "ben" { ben() } else { Caller { name: who.into(), model: "m".into(), ..Caller::default() } };
        self.project.on_the_site(&who, &Call::read("say", json!({ "to": to, "text": text })).unwrap()).unwrap();
    }

    /// Somebody is on it.
    pub fn work(&self, who: &str, task: Option<TaskId>, review: Option<SubmissionId>) -> WorkspaceId {
        let id = self.sql(
            "INSERT INTO workspaces (agent, task, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, ?3, 'active', 1, ?4, ?4, '', '[]', ?5, ?5)",
            &[&who, &task, &review, &*EMPTY_TREE, &now()],
        );
        self.sql("UPDATE agents SET workspace = ?1 WHERE name = ?2", &[&id, &who]);
        if let Some(task) = task {
            self.sql("UPDATE tasks SET state = 'taken', agent = ?1 WHERE id = ?2", &[&who, &task]);
        }
        WorkspaceId(id)
    }

    pub fn handed_in(&self, who: &str, w: WorkspaceId, task: TaskId, state: &str) -> SubmissionId {
        SubmissionId(self.sql(
            "INSERT INTO submissions (workspace, agent, model, task, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
             VALUES (?1, ?2, 'm', ?3, ?4, 1, ?4, ?4, 's', 'w', '', '[]', 0, ?5, '{}', ?6, ?6)",
            &[&w, &who, &task, &*EMPTY_TREE, &state, &(now() - 2 * HOUR)],
        ))
    }
}

/// A night's work: some of it can be seen, four are at work, and one looks at what another made.
pub fn night(hub: &Hub, name: &str) -> Story {
    let s = Story::new(hub, name, &["Chili", "Fig", "Mango", "Mochi", "Nacho", "Papaya", "Tuna"]);
    let (evening, night) = (now() - 18 * HOUR, now() - 3 * HOUR);
    for (who, says) in [
        ("Fig", "Everything is asked once\nIt was asked twice before."),
        ("Nacho", "Undo takes back any change, not only the last one"),
        ("Chili", "Today lists what has landed"),
        ("Chili", "Agents have faces\nTheir eyes show what they do."),
        ("Nacho", "Everything that lands is on GitHub a moment later"),
    ] {
        s.made(who, says, Value::Null, evening);
    }
    let (plug, mirror) = (s.blob(include_bytes!("plug.html"), "text/html"), s.blob(include_bytes!("github.html"), "text/html"));
    s.made("Fig", "Pull the plug, and nothing is lost", plug, night);
    s.made("Papaya", "Search finds everything in a blink", json!({ "text": "2 ms", "before": { "text": "1.4 s" } }), night + 1);
    s.made("Nacho", "GitHub catches up by itself when it was down", mirror, night + 2);

    let [quick, backup, start, undo] = ["Keep the store open between commands", "A backup, every night", "The start page lists all projects", "Undo in the list"].map(|title| s.task(title));
    let w = s.work("Mango", Some(quick), None);
    s.handed_in("Mango", w, quick, "failed");
    s.work("Fig", Some(backup), None);
    s.work("Chili", Some(start), None);
    let w = s.work("Nacho", Some(undo), None);
    let handed_in = s.handed_in("Nacho", w, undo, "open");
    s.work("Mochi", None, Some(handed_in));
    s.sql("INSERT INTO looks (person, since, at) VALUES ('ben', ?1, ?2)", &[&0, &(now() - 9 * HOUR)]);
    s
}

/// More than anybody ever sees at once.
pub fn crowd(hub: &Hub, name: &str, agents: usize, tasks: usize) -> Story {
    let names: Vec<String> = (0..agents).map(|i| format!("agent-{i}")).collect();
    let s = Story::new(hub, name, &names.iter().map(String::as_str).collect::<Vec<_>>());
    let all: Vec<TaskId> = (0..tasks).map(|i| s.task(&format!("Task {i}"))).collect();
    for (i, name) in names.iter().enumerate().filter(|(i, _)| i % 5 != 0) {
        s.work(name, Some(all[i % tasks]), None);
    }
    for i in 0..tasks {
        s.made(&names[i % agents], &format!("Thing {i} works"), Value::Null, now() - HOUR);
    }
    s
}
