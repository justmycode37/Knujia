//! The tables of schema.sql as types.

use knujia_core::commands::Verdict;
use knujia_core::ids::*;
use knujia_core::paths::leading;
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, words};
use rusqlite::ToSql;
use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ValueRef};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::ops::{Deref, DerefMut};

/// What can be read with [`View::all`](crate::project::View::all).
pub trait Row: Sized {
    const TABLE: &'static str;
    const COLUMNS: &'static str;
    fn read(row: &rusqlite::Row) -> rusqlite::Result<Self>;
}

/// Defines structs that have the same fields as a table, in any order.
macro_rules! rows {
    ($($(#[$doc:meta])* $name:ident in $table:ident { $($(#[$field_doc:meta])* $field:ident: $type:ty,)* })*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name { $($(#[$field_doc])* pub $field: $type,)* }

        impl Row for $name {
            const TABLE: &'static str = stringify!($table);
            const COLUMNS: &'static str = {
                let all = concat!($(stringify!($table), ".", stringify!($field), ", "),*);
                all.split_at(all.len() - 2).0
            };
            fn read(row: &rusqlite::Row) -> rusqlite::Result<$name> {
                let mut at = 0..;
                Ok($name { $($field: row.get(at.next().unwrap_or(0usize))?),* })
            }
        }
    )*};
}

rows! {
    Agent in agents {
        name: String,
        /// The username of whoever it belongs to. A person belongs to themselves.
        owner: String,
        person: bool,
        model: String,
        computer: String,
        /// What it came in with, such as "claude".
        program: String,
        session: String,
        workspace: Option<WorkspaceId>,
        /// When it was last heard from, for people and for the hub: see [`crate::team::Presence`].
        seen: Millis,
        heard: Millis,
    }

    Change in changes {
        id: ChangeId,
        hash: Hash,
        tree: Hash,
        kind: ChangeKind,
        agent: String,
        model: String,
        task: Option<TaskId>,
        submission: Option<SubmissionId>,
        summary: String,
        why: String,
        ruled_out: String,
        /// What a person noticed, in their words. Only older changes have that.
        people: String,
        detail: Json<Map<String, Value>>,
        at: Millis,
        /// For which person of the hub it counts. In a history that came in: only what they have committed.
        person: Option<String>,
        /// The day where its author was, counted from 1970.
        day: Option<i64>,
        /// See [`crate::counts`]. None of them is there before all of them are.
        files: Option<i64>,
        added: Option<i64>,
        removed: Option<i64>,
    }

    Task in tasks {
        id: TaskId,
        title: String,
        spec: String,
        priority: u32,
        state: TaskState,
        agent: Option<String>,
        made_by: String,
        result: String,
        at: Millis,
        updated: Millis,
    }

    Workspace in workspaces {
        id: WorkspaceId,
        agent: String,
        task: Option<TaskId>,
        review: Option<SubmissionId>,
        undoes: Option<ChangeId>,
        state: WorkState,
        base: ChangeId,
        base_tree: Hash,
        tree: Hash,
        checkpoint: Option<CheckpointId>,
        note: String,
        conflicts: Json<Vec<Open>>,
        /// What it has of the edits of people, as ids of [`Taken`].
        taken: Json<Vec<i64>>,
        at: Millis,
        updated: Millis,
    }

    /// Edits of a person that somebody has taken along: what the person had without them, and with them.
    Taken in taken {
        id: i64,
        /// The person's.
        work: WorkspaceId,
        base_tree: Hash,
        tree: Hash,
        /// Since this change trunk has what somebody has made out of them.
        landed: Option<ChangeId>,
        /// Where only some of these edits went on, there are two parts, which count from then on.
        part_of: Option<i64>,
        /// What it was a part of in the beginning.
        origin: Option<i64>,
    }

    Checkpoint in checkpoints {
        id: CheckpointId,
        workspace: WorkspaceId,
        parent: Option<CheckpointId>,
        base: ChangeId,
        base_tree: Hash,
        tree: Hash,
        conflicts: Json<Vec<Open>>,
        taken: Json<Vec<i64>>,
        note: String,
        by_hand: bool,
        at: Millis,
    }

    Submission in submissions {
        id: SubmissionId,
        workspace: WorkspaceId,
        agent: String,
        model: String,
        task: Option<TaskId>,
        undoes: Option<ChangeId>,
        handed: Hash,
        base: ChangeId,
        base_tree: Hash,
        tree: Hash,
        summary: String,
        why: String,
        ruled_out: String,
        proof: Json<Vec<Value>>,
        /// What lands with it of the edits of people.
        taken: Json<Vec<i64>>,
        more: bool,
        state: Landing,
        detail: Json<Map<String, Value>>,
        change: Option<ChangeId>,
        at: Millis,
        updated: Millis,
    }

    Review in reviews {
        submission: SubmissionId,
        agent: String,
        model: String,
        verdict: Verdict,
        text: String,
        repaired: Json<Vec<String>>,
        at: Millis,
    }

    CheckRun in check_runs {
        id: i64,
        passed: bool,
        number: Option<f64>,
        ran: Option<i64>,
        output: String,
        ms: i64,
        /// On which it ran.
        computer: String,
    }

    /// Something that a message points at or shows, as its writer had it.
    Point in points {
        message: MessageId,
        /// The words of the message that mean it. Empty if they are no words of their own.
        said: String,
        /// If the same words are there several times, which of them, from 0 on.
        which: u32,
        path: String,
        file: Hash,
        /// Its lines, or 0 for all of it.
        first: u32,
        last: u32,
        /// What these lines are, or empty. Of a file that is shown, what a browser calls its kind.
        name: String,
        kind: Meant,
    }

    Message in messages {
        id: MessageId,
        sender: String,
        target: String,
        text: String,
        task: Option<TaskId>,
        reply_to: Option<MessageId>,
        state: Talk,
        at: Millis,
    }
}

words! {
    pub enum ChangeKind {
        /// The beginning of a project.
        Start = "start",
        Land = "land",
        /// Takes an earlier change back out.
        Undo = "undo",
        Import = "import",
    }
}

words! {
    pub enum TaskState { Open = "open", Taken = "taken", Done = "done", Cancelled = "cancelled" }
}

words! {
    pub enum WorkState {
        Active = "active",
        Landed = "landed",
        /// Over without landing. If it was a task, the next one who takes it goes on from here.
        Closed = "closed",
        /// Its agent was silent for too long. It can come back as long as nobody else took the task.
        Lost = "lost",
    }
}

words! {
    /// Where a submission is.
    pub enum Landing {
        /// On its way: merged, checked, reviewed.
        Open = "open",
        Landed = "landed",
        Collided = "collided",
        Failed = "failed",
        /// A reviewer wants something changed.
        Changes = "changes",
        /// Its agent handed in something newer, or gave up.
        Withdrawn = "withdrawn",
    }
}

words! {
    /// Why something is kept with a message.
    pub enum Meant {
        /// The text says where it is.
        Place = "place",
        /// The text only has the name of a function, and nobody has to read it.
        Name = "name",
        /// The message brings a file.
        File = "file",
    }
}

words! {
    /// What became of a message.
    pub enum Talk {
        /// It wants no answer.
        Said = "said",
        /// It waits for one.
        Open = "open",
        Answered = "answered",
        /// It was said to a file or directory, and something else is true there now.
        Replaced = "replaced",
    }
}

/// A collision in a workspace that its agent still has to settle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub path: String,
    /// The file has both versions in it, between markers. Otherwise `what` says what is to be decided.
    pub marked: bool,
    #[serde(default)]
    pub what: String,
    /// What the merge left there. Another content means that somebody decided, if they have seen this.
    pub hash: Option<Hash>,
    /// An answer has shown it to the agent.
    #[serde(default)]
    pub seen: bool,
    /// The agent knows. If it lands now without changing anything, it is fine with it.
    #[serde(default)]
    pub told: bool,
}

impl Open {
    pub fn line(&self) -> String {
        if self.marked { leading(&self.path) } else { format!("{}: {}", leading(&self.path), self.what) }
    }
}

/// A column with JSON in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Json<T>(pub T);

impl<T> Deref for Json<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for Json<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: Serialize> ToSql for Json<T> {
    fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
        let text = serde_json::to_string(&self.0).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        text.to_sql(to)
    }
}

impl<T: DeserializeOwned> FromSql for Json<T> {
    fn column_result(value: ValueRef) -> FromSqlResult<Json<T>> {
        serde_json::from_str(value.as_str()?).map(Json).map_err(|e| FromSqlError::Other(e.into()))
    }
}

impl Change {
    /// By nobody, and it says nothing yet. `Tx::add_change` gives it its id and its hash.
    pub fn new(kind: ChangeKind, tree: Hash) -> Change {
        let [agent, model, summary, why, ruled_out, people] = [const { String::new() }; 6];
        Change { id: ChangeId(0), hash: tree, tree, kind, agent, model, task: None, submission: None, summary, why, ruled_out, people, detail: Json::default(), at: now(), person: None, day: None, files: None, added: None, removed: None }
    }
}

impl Task {
    pub fn is_over(&self) -> bool {
        matches!(self.state, TaskState::Done | TaskState::Cancelled)
    }
}

/// Where a submission has the snapshot that its author made it on, if a reviewer has moved it to a newer one.
pub const MADE_ON: &str = "made_on";

impl Submission {
    /// The edits of its author, without what reviewers have repaired: from this snapshot to that one.
    pub fn as_handed(&self) -> [Hash; 2] {
        let made_on = self.detail.get(MADE_ON).and_then(|hash| hash.as_str()?.parse().ok());
        [made_on.unwrap_or(self.base_tree), self.handed]
    }
}

impl Workspace {
    /// Edits that belong to no task yet.
    pub fn is_loose(&self) -> bool {
        self.task.is_none() && self.review.is_none()
    }

    pub fn has_edits(&self) -> bool {
        self.tree != self.base_tree
    }
}
