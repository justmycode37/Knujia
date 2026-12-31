//! A hub with a night's work in it, as a team would have left it.

use knujia_core::ids::*;
use knujia_core::objects::{EMPTY_TREE, Entry, FileRef, Kind, NewObjects, Node, Tree};
use knujia_core::policy::{Check, Measure, Policy};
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
    Caller { name: "ben".into(), person: true, ..Caller::default() }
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

    pub fn made(&self, who: &str, task: Option<TaskId>, people: &str, proof: Value, at: Millis) -> ChangeId {
        let detail = json!({ "proof": if proof.is_null() { json!([]) } else { json!([proof]) } }).as_object().cloned().unwrap();
        let new = Change { agent: who.into(), task, summary: "Rewrite src/hub/store.rs, close T12".into(), people: people.into(), detail: Json(detail), at, ..Change::new(ChangeKind::Land, *EMPTY_TREE) };
        self.project.write(|tx| Ok(tx.add_change(new)?.id)).unwrap()
    }

    /// A product of one page, and what is new about it.
    pub fn shows(&self, who: &str, people: &str, page: &str) -> ChangeId {
        let mut new = NewObjects::default();
        let hash = Hash::of(page.as_bytes());
        new.blobs.insert(hash, page.as_bytes().into());
        let tree = Tree::new(vec![Entry { name: "index.html".into(), node: Node::File(FileRef { kind: Kind::File, hash }) }]);
        let root = tree.hash();
        new.trees.insert(root, Arc::new(tree));
        let change = self.made(who, None, people, Value::Null, now());
        self.project.write(|tx| tx.put(&tx.pack(new)?)).unwrap();
        self.sql("UPDATE changes SET tree = ?1 WHERE id = ?2", &[&root, &change]);
        change
    }

    pub fn wish(&self, wish: &str, priority: u32, state: &str) -> TaskId {
        TaskId(self.sql(
            "INSERT INTO tasks (title, spec, priority, state, made_by, wish, result, at, updated, done) VALUES (?1, '', ?2, ?3, 'ben', ?1, '', ?4, ?4, ?4)",
            &[&wish, &priority, &state, &(now() - 20 * HOUR)],
        ))
    }

    pub fn part(&self, goal: Option<TaskId>, people: &str, state: &str) -> TaskId {
        TaskId(self.sql(
            "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, at, updated) VALUES ('Fix parse_tree() in src/a.rs', 'see T1', 1, ?1, 'opus-1', '', ?2, ?3, '', ?4, ?4)",
            &[&state, &goal, &people, &(now() - 19 * HOUR)],
        ))
    }

    /// Somebody is on it.
    pub fn work(&self, who: &str, task: Option<TaskId>, review: Option<SubmissionId>, files: &[&str]) -> WorkspaceId {
        let id = self.sql(
            "INSERT INTO workspaces (agent, task, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, ?3, 'active', 1, ?4, ?4, '', '[]', ?5, ?5)",
            &[&who, &task, &review, &*EMPTY_TREE, &now()],
        );
        self.sql("UPDATE agents SET workspace = ?1 WHERE name = ?2", &[&id, &who]);
        for file in files {
            self.project.write(|tx| tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (tx.path_id(file)?, id))).unwrap();
        }
        if let Some(task) = task {
            self.sql("UPDATE tasks SET state = 'taken', agent = ?1 WHERE id = ?2", &[&who, &task]);
        }
        WorkspaceId(id)
    }

    pub fn handed_in(&self, who: &str, w: WorkspaceId, task: TaskId, state: &str, people: &str) -> SubmissionId {
        SubmissionId(self.sql(
            "INSERT INTO submissions (workspace, agent, model, task, handed, base, base_tree, tree, summary, why, ruled_out, people, proof, more, state, detail, at, updated)
             VALUES (?1, ?2, 'm', ?3, ?4, 1, ?4, ?4, 's', 'w', '', ?5, '[]', 0, ?6, '{}', ?7, ?7)",
            &[&w, &who, &task, &*EMPTY_TREE, &people, &state, &(now() - 2 * HOUR)],
        ))
    }

    pub fn says(&self, from: &str, to: &str, text: &str, options: Value, at: Millis) -> MessageId {
        MessageId(self.sql("INSERT INTO messages (sender, target, text, options, at, about, state) VALUES (?1, ?2, ?3, ?4, ?5, '', iif(?4 = '[]', 'said', 'open'))", &[&from, &to, &text, &options.to_string(), &at]))
    }

    /// What was measured at each change that has `number`.
    pub fn measured(&self, goal: TaskId, unit: &str, target: f64, numbers: &[(ChangeId, f64)]) {
        let measure = Some(Measure { unit: unit.into(), goal: target, more: false, wish: Some(goal) });
        let check = Check { measure, ..Check::new("speed", "./speed.sh") };
        self.project.set_policy(Policy { checks: vec![check], ..Policy::default() }).unwrap();
        for (change, number) in numbers {
            let tree = Hash::of(&change.0.to_le_bytes());
            self.sql("UPDATE changes SET tree = ?1 WHERE id = ?2", &[&tree, change]);
            self.sql("INSERT INTO check_runs (tree, name, run, passed, number, output, ms, at) VALUES (?1, 'speed', './speed.sh', 1, ?2, 'src/a.rs:4 ok', 1, 0)", &[&tree, number]);
        }
    }
}

/// The night of the prototype: three things got better, one question, four at work.
pub fn night(hub: &Hub, name: &str) -> Story {
    let team = ["opus-1", "opus-2", "neon-fast", "neon-1", "opus-3", "neon-scale", "astra-1"];
    let s = Story::new(hub, name, &team);
    let (evening, night) = (now() - 18 * HOUR, now() - 3 * HOUR);
    let fast = s.wish("make every command feel instant", 9, "open");
    let safe = s.wish("it must never lose anything, even if my Mac dies", 8, "open");
    let site = s.wish("a site I actually enjoy opening", 7, "open");
    let github = s.wish("keep my GitHub in sync", 6, "done");

    let numbers = [
        ("opus-2", 54.0, ""),
        ("opus-2", 41.0, "Everything was asked twice. Now it is asked once"),
        ("neon-scale", 28.0, "It knows where to look"),
        ("neon-fast", 19.0, "It stays awake now, instead of getting up for every little thing"),
    ];
    let first = now() - 21 * HOUR;
    let numbers: Vec<_> = numbers.into_iter().enumerate().map(|(i, (who, number, people))| (s.made(who, None, people, Value::Null, if i == 0 { first } else { evening + i as i64 }), number)).collect();

    for (who, goal, people, at) in [
        ("opus-3", safe, "Take back whatever you did\nAlso if it was last week.", evening),
        ("opus-1", site, "No more lists\nYou see what is different for you, not what was done for it.", evening),
        ("opus-1", site, "Your team has faces\nAnd their eyes show what they do.", evening + 1),
        ("opus-3", github, "Everything you make shows up there\nA moment later.", evening),
        ("opus-3", github, "It catches up when GitHub was down\nThey cut the line for two hours to be sure.", evening + 1),
    ] {
        s.made(who, Some(goal), people, Value::Null, at);
    }
    let plug = s.blob(include_bytes!("plug.html"), "text/html");
    let mirror = s.blob(include_bytes!("github.html"), "text/html");
    s.made("opus-2", Some(safe), "Pull the plug, and nothing is lost\nYou said: “even if my Mac dies”. So let it die.\nNot: every few seconds, because then a crash costs you your last words", plug, night);
    s.made("neon-scale", None, "Search finds everything in a blink\nYou said: “make it feel instant”.", json!({ "text": "2 ms", "before": { "text": "1.4 s" } }), night + 1);
    s.made("opus-3", Some(github), "Your GitHub stays up to date by itself\nEven when GitHub is down. Switch it off.", mirror, night + 2);
    s.measured(fast, "ms", 5.0, &numbers);

    let quick = s.part(Some(fast), "makes everything answer at once", "open");
    let backup = s.part(Some(safe), "A backup, every night", "open");
    s.part(Some(safe), "A new Mac goes on where the old one stopped", "open");
    let start = s.part(Some(site), "A new start page", "open");
    s.part(Some(site), "The same joy on your phone", "open");
    let undo = s.part(Some(safe), "Undo everywhere", "open");
    let w = s.work("neon-fast", Some(quick), None, &["src/store.rs"]);
    s.handed_in("neon-fast", w, quick, "failed", "");
    s.work("opus-2", Some(backup), None, &["src/store.rs"]);
    s.work("opus-1", Some(start), None, &[]);
    let w = s.work("opus-3", Some(undo), None, &[]);
    let handed_in = s.handed_in("opus-3", w, undo, "open", "Undo everywhere");
    s.work("neon-1", None, Some(handed_in), &[]);
    s.says("opus-2", "ben", "The backup is one file on your Mac. Should it also go somewhere else?", json!(["Only on my Mac for now: Nothing leaves your computer.", "Also to my iCloud Drive: Survives a stolen Mac."]), now() - HOUR / 4);
    s.sql("INSERT INTO looks (person, since, at) VALUES ('ben', ?1, ?2)", &[&0, &(now() - 9 * HOUR)]);
    s
}

/// More than anybody ever sees at once.
pub fn crowd(hub: &Hub, name: &str, agents: usize, tasks: usize) -> Story {
    let names: Vec<String> = (0..agents).map(|i| format!("agent-{i}")).collect();
    let s = Story::new(hub, name, &names.iter().map(String::as_str).collect::<Vec<_>>());
    let wishes: Vec<TaskId> = (0..tasks / 20).map(|i| s.wish(&format!("the {i}th thing that I always wanted to have"), 1 + (i % 5) as u32, if i % 3 == 0 { "done" } else { "open" })).collect();
    let mut rest: Vec<TaskId> = vec![];
    s.project
        .write(|tx| {
            for i in 0..tasks {
                let id = tx.insert(
                    "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, at, updated) VALUES ('t', '', 1, ?1, 'agent-1', '', ?2, ?3, '', ?4, ?4)",
                    (if i % 2 == 0 { "done" } else { "open" }, wishes[i % wishes.len()], format!("Part {i}"), now() - HOUR),
                )?;
                rest.push(TaskId(id));
            }
            for (i, task) in rest.iter().enumerate().filter(|(i, _)| i % 2 == 0) {
                tx.add_change(Change { agent: names[i % agents].clone(), task: Some(*task), people: format!("Thing {i} works"), at: now() - HOUR, ..Change::new(ChangeKind::Land, *EMPTY_TREE) })?;
            }
            for (i, name) in names.iter().enumerate().filter(|(i, _)| i % 5 != 0) {
                let w = tx.insert(
                    "INSERT INTO workspaces (agent, task, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, 'active', 1, ?3, ?3, '', '[]', 1, 1)",
                    (name, rest[(2 * i + 1) % tasks], *EMPTY_TREE),
                )?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w, name))?;
                for f in 0..5 {
                    tx.run("INSERT OR IGNORE INTO edits (path, workspace) VALUES (?1, ?2)", (tx.path_id(&format!("src/{}.rs", (i * 7 + f) % 300))?, w))?;
                }
            }
            Ok(())
        })
        .unwrap();
    s
}
