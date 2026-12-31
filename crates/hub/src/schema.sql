-- One project, in one file. rows.rs has the same tables as types.
--
-- This is the first of the STEPS in project.rs. Once a version is out it never changes again: what
-- comes later is another step.

CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

-- Contents of files, and directories (core/objects.rs). Each is there only once.
CREATE TABLE objects (
  id INTEGER PRIMARY KEY,
  hash BLOB NOT NULL,
  is_tree INTEGER NOT NULL,
  size INTEGER NOT NULL,              -- before it was compressed
  data BLOB NOT NULL,
  UNIQUE (hash, is_tree));

-- Paths are long, and come up in many rows.
CREATE TABLE paths (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);

-- Everyone who was ever here. The order in which they joined decides what they look like.
CREATE TABLE agents (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  person INTEGER NOT NULL,
  model TEXT NOT NULL,
  session TEXT NOT NULL,              -- its conversation. Two names with the same one are one author
  workspace INTEGER REFERENCES workspaces, -- what its directory follows
  at INTEGER NOT NULL,
  seen INTEGER NOT NULL);
CREATE INDEX agents_workspace ON agents (workspace) WHERE workspace IS NOT NULL;

-- When a person was here last, and since when things are new to them.
CREATE TABLE looks (person TEXT PRIMARY KEY, since INTEGER NOT NULL, at INTEGER NOT NULL) WITHOUT ROWID;

-- What came in last from a directory, by the stamp of the answer it holds (core/wire.rs).
CREATE TABLE desks (agent TEXT NOT NULL, stamp INTEGER NOT NULL, turn INTEGER NOT NULL, tree BLOB NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (agent, stamp));
CREATE INDEX desks_at ON desks (at);

-- What each agent has read since its conversation began: a version of a file, and which lines (0: all).
CREATE TABLE seen (
  agent TEXT NOT NULL,
  path INTEGER NOT NULL REFERENCES paths,
  first INTEGER NOT NULL,
  last INTEGER NOT NULL,
  hash BLOB NOT NULL,
  at INTEGER NOT NULL,                -- it knows how this went on up to this change
  heard INTEGER NOT NULL,             -- it hasn't read this, only heard of it from the hub
  PRIMARY KEY (agent, path, first, last)) WITHOUT ROWID;

-- What the agent of some work has heard about other work, so that it doesn't hear it twice.
CREATE TABLE told (
  workspace INTEGER NOT NULL REFERENCES workspaces,
  other INTEGER NOT NULL REFERENCES workspaces,
  what TEXT NOT NULL,
  PRIMARY KEY (workspace, other, what)) WITHOUT ROWID;

-- Trunk. One line without gaps: the change before this one has the id before this one.
CREATE TABLE changes (
  id INTEGER PRIMARY KEY,
  hash BLOB NOT NULL,                 -- of everything in this row and the hash before it
  tree BLOB NOT NULL,
  kind TEXT NOT NULL,
  agent TEXT NOT NULL,
  model TEXT NOT NULL,
  task INTEGER REFERENCES tasks,
  submission INTEGER REFERENCES submissions,
  summary TEXT NOT NULL,
  why TEXT NOT NULL,
  ruled_out TEXT NOT NULL,
  people TEXT NOT NULL,               -- what a person will notice, in their words
  detail TEXT NOT NULL,               -- JSON: checks, reviews, proof, what was merged
  at INTEGER NOT NULL);
CREATE INDEX changes_task ON changes (task) WHERE task IS NOT NULL;
CREATE INDEX changes_people ON changes (at) WHERE people <> '';

CREATE TABLE change_paths (
  path INTEGER NOT NULL REFERENCES paths,
  change INTEGER NOT NULL REFERENCES changes,
  moved_from INTEGER REFERENCES paths,
  PRIMARY KEY (path, change)) WITHOUT ROWID;

CREATE TABLE tasks (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL,
  spec TEXT NOT NULL,
  priority INTEGER NOT NULL,
  state TEXT NOT NULL,
  agent TEXT,                         -- who is on it
  made_by TEXT NOT NULL,
  wish TEXT NOT NULL,                 -- a person's own words. A task that has some is a goal
  goal INTEGER REFERENCES tasks,      -- the goal it helps to reach
  fresh INTEGER NOT NULL DEFAULT 0,   -- only for somebody who hasn't worked for its goal
  people TEXT NOT NULL DEFAULT '',     -- what they will notice when it is done, in their words
  result TEXT NOT NULL,
  at INTEGER NOT NULL,
  updated INTEGER NOT NULL);
CREATE INDEX tasks_open ON tasks (priority DESC, id) WHERE state = 'open';
CREATE INDEX tasks_title ON tasks (lower(title)) WHERE state IN ('open', 'taken');
CREATE INDEX tasks_updated ON tasks (updated, id);
CREATE INDEX tasks_goal ON tasks (goal) WHERE goal IS NOT NULL;

CREATE TABLE task_needs (
  task INTEGER NOT NULL REFERENCES tasks,
  needs INTEGER NOT NULL REFERENCES tasks,
  PRIMARY KEY (task, needs)) WITHOUT ROWID;
CREATE INDEX task_needs_needs ON task_needs (needs, task);

-- One agent's work: on a task, on the review of a submission, or edits that belong to nothing yet.
CREATE TABLE workspaces (
  id INTEGER PRIMARY KEY,
  agent TEXT NOT NULL,
  task INTEGER REFERENCES tasks,
  review INTEGER REFERENCES submissions,
  undoes INTEGER REFERENCES changes,  -- it takes this change back out of trunk
  state TEXT NOT NULL,
  base INTEGER NOT NULL REFERENCES changes, -- the newest change that is in it
  base_tree BLOB NOT NULL,            -- its edits are what differs from this
  tree BLOB NOT NULL,
  checkpoint INTEGER,
  note TEXT NOT NULL,
  conflicts TEXT NOT NULL,            -- JSON: what still has to be settled
  at INTEGER NOT NULL,
  updated INTEGER NOT NULL);
CREATE INDEX workspaces_agent ON workspaces (agent, id) WHERE state IN ('active', 'lost');
CREATE INDEX workspaces_task ON workspaces (task, id);

-- Which active work edits which files.
CREATE TABLE edits (
  path INTEGER NOT NULL REFERENCES paths,
  workspace INTEGER NOT NULL REFERENCES workspaces,
  PRIMARY KEY (path, workspace)) WITHOUT ROWID;
CREATE INDEX edits_workspace ON edits (workspace);

CREATE TABLE checkpoints (
  id INTEGER PRIMARY KEY,
  workspace INTEGER NOT NULL REFERENCES workspaces,
  parent INTEGER,                     -- the state this one came from
  base INTEGER NOT NULL,
  base_tree BLOB NOT NULL,
  tree BLOB NOT NULL,
  conflicts TEXT NOT NULL,
  note TEXT NOT NULL,
  by_hand INTEGER NOT NULL,           -- somebody meant to save this. The others came by themselves
  at INTEGER NOT NULL);
CREATE INDEX checkpoints_workspace ON checkpoints (workspace, id);

CREATE TABLE submissions (
  id INTEGER PRIMARY KEY,
  workspace INTEGER NOT NULL REFERENCES workspaces,
  agent TEXT NOT NULL,
  model TEXT NOT NULL,
  task INTEGER REFERENCES tasks,
  undoes INTEGER REFERENCES changes,
  handed BLOB NOT NULL,               -- what its author handed in
  base INTEGER NOT NULL REFERENCES changes,
  base_tree BLOB NOT NULL,
  tree BLOB NOT NULL,                 -- the same, or what a reviewer has made of it
  summary TEXT NOT NULL,
  why TEXT NOT NULL,
  ruled_out TEXT NOT NULL,
  people TEXT NOT NULL,
  proof TEXT NOT NULL,                -- JSON
  more INTEGER NOT NULL,              -- a step: the task goes on
  state TEXT NOT NULL,
  detail TEXT NOT NULL,               -- JSON: how it went
  change INTEGER REFERENCES changes,
  at INTEGER NOT NULL,
  updated INTEGER NOT NULL);
CREATE INDEX submissions_open ON submissions (id) WHERE state = 'open';
CREATE INDEX submissions_workspace ON submissions (workspace, id);

CREATE TABLE reviews (
  submission INTEGER NOT NULL REFERENCES submissions,
  agent TEXT NOT NULL,
  model TEXT NOT NULL,
  verdict TEXT NOT NULL,
  text TEXT NOT NULL,
  repaired TEXT NOT NULL,             -- JSON: the files they changed
  at INTEGER NOT NULL,
  PRIMARY KEY (submission, agent)) WITHOUT ROWID;

CREATE TABLE check_runs (
  id INTEGER PRIMARY KEY,
  tree BLOB NOT NULL,
  name TEXT NOT NULL,
  run TEXT NOT NULL,
  passed INTEGER NOT NULL,
  number REAL,                        -- what it measured
  output TEXT NOT NULL,
  ms INTEGER NOT NULL,
  forgotten INTEGER NOT NULL DEFAULT 0, -- its author asked for another try
  at INTEGER NOT NULL);
CREATE INDEX check_runs_tree ON check_runs (tree, name);
CREATE INDEX check_runs_name ON check_runs (name, run);

CREATE TABLE messages (
  id INTEGER PRIMARY KEY,
  sender TEXT NOT NULL,               -- empty: the hub itself
  target TEXT NOT NULL,               -- agents, T4, a path, "person", "team", "all". From the hub: what its news is about
  text TEXT NOT NULL,
  task INTEGER REFERENCES tasks,
  reply_to INTEGER REFERENCES messages,
  options TEXT NOT NULL,              -- JSON: the answers to choose from
  about TEXT NOT NULL,                -- what a person had in front of them when they wrote it
  state TEXT NOT NULL,
  agent TEXT,                         -- who is to answer a person
  due INTEGER,                        -- when the hub looks after it again
  at INTEGER NOT NULL);
CREATE INDEX messages_task ON messages (task, id) WHERE task IS NOT NULL;
CREATE INDEX messages_reply_to ON messages (reply_to) WHERE reply_to IS NOT NULL;
CREATE INDEX messages_open ON messages (id) WHERE state = 'open';
CREATE INDEX messages_due ON messages (due) WHERE due IS NOT NULL;

-- What was said to files, directories and changes (/C3), for whoever comes to them later.
CREATE TABLE places (
  path TEXT NOT NULL,                 -- ".": the whole project
  message INTEGER NOT NULL REFERENCES messages,
  PRIMARY KEY (path, message)) WITHOUT ROWID;
CREATE INDEX places_message ON places (message);

-- Who gets a message, and whether it has arrived.
CREATE TABLE receipts (
  agent TEXT NOT NULL,
  message INTEGER NOT NULL REFERENCES messages,
  rank INTEGER NOT NULL,              -- the smallest comes first
  given TEXT,                         -- the call it was given with
  at INTEGER,                         -- when that was
  read INTEGER,                       -- since when it is known that the answer to that call arrived
  PRIMARY KEY (agent, message)) WITHOUT ROWID;
CREATE INDEX receipts_unread ON receipts (agent, rank, message) WHERE read IS NULL;
CREATE INDEX receipts_given ON receipts (agent, given) WHERE read IS NULL AND given IS NOT NULL;

-- Agents whose programs the hub starts.
CREATE TABLE crew (
  agent TEXT PRIMARY KEY,
  program TEXT NOT NULL,
  model TEXT NOT NULL,                -- what the person asked for. Empty: whatever the program takes
  dir TEXT NOT NULL,
  session TEXT NOT NULL,              -- the conversation it is in, as its program calls it
  until INTEGER NOT NULL,             -- it isn't started before then
  strikes INTEGER NOT NULL,           -- how often in a row it ended without having done anything
  trouble TEXT NOT NULL) WITHOUT ROWID; -- why it doesn't work, in words for people

-- Everything that happens, for whoever watches: the site, the copy on GitHub.
CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  agent TEXT NOT NULL,
  about TEXT NOT NULL,                -- an id
  text TEXT NOT NULL,
  at INTEGER NOT NULL);

-- What a call was answered, in case that got lost and it is made again.
CREATE TABLE calls (
  agent TEXT NOT NULL,
  id TEXT NOT NULL,
  reply TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (agent, id)) WITHOUT ROWID;
CREATE INDEX calls_at ON calls (at);
