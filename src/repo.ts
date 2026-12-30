import { createHash } from 'node:crypto';
import { EventEmitter } from 'node:events';
import { Db } from './db.ts';
import { fail } from './errors.ts';
import { renames } from './merge.ts';
import { EMPTY_TREE, OBJECT_SCHEMA, Objects } from './objects.ts';
import { DEFAULT_POLICY, updatePolicy, type Policy } from './policy.ts';
import { id, type IdKind } from './util.ts';

/** Who is calling. Agents work; humans also set the rules. */
export type Agent = { name: string; role: 'agent' | 'human'; model: string };

export type ChangeRow = {
  id: number; hash: string; parent: number | null; tree: string; kind: 'init' | 'land' | 'import' | 'revert';
  agent: string; model: string; task: number | null; submission: number | null;
  summary: string; why: string; rejected: string; evidence: string; extra: string; at: number;
};
export type TaskRow = {
  id: number; title: string; spec: string; accept: string; priority: number;
  state: 'open' | 'claimed' | 'done' | 'cancelled'; assignee: string | null; created_by: string;
  paths: string; result: string; at: number; updated: number;
};
export type WorkspaceRow = {
  id: number; agent: string; task: number; state: 'active' | 'landed' | 'dropped' | 'discarded' | 'orphaned';
  base_change: number; base_tree: string; tree: string; checkpoint: number | null;
  note: string; conflicts: string; at: number; updated: number;
};
export type SubmissionState =
  | 'queued' | 'checking' | 'awaiting_review'
  | 'landed' | 'conflict' | 'checks_failed' | 'changes_requested' | 'blocked' | 'empty' | 'failed'
  | 'superseded' | 'withdrawn';
export type SubmissionRow = {
  id: number; workspace: number; agent: string; model: string; task: number; kind: 'land' | 'revert';
  base_change: number; base_tree: string; tree: string; summary: string; why: string; rejected: string;
  closes: number; state: SubmissionState; detail: string; extra: string; change: number | null; at: number; updated: number;
};
export type ReviewRow = {
  id: number; submission: number; agent: string; role: Agent['role']; model: string;
  verdict: 'pending' | 'approve' | 'request_changes' | 'comment'; body: string; findings: string; at: number;
};
export type PlanRow = {
  id: number; agent: string; workspace: number; pattern: string; exclusive: number; text: string; at: number;
};
export type MessageRow = {
  id: number; sender: string; target: string; task: number | null; kind: string; body: string;
  reply_to: number | null; refs: string; at: number;
};
export type PromiseRow = {
  id: number; agent: string; workspace: number | null; task: number | null; path: string; code: string; note: string;
  state: 'open' | 'kept' | 'withdrawn' | 'replaced'; told: string; change: number | null; at: number;
};
export type NoteRow = {
  id: number; agent: string; kind: string; title: string; body: string; paths: string;
  task: number | null; replaced_by: number | null; at: number;
};

/** Submissions the hub is still working on. */
export const OPEN_STATES = `('queued', 'checking', 'awaiting_review')`;

const SCHEMA = `
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS changes (
  id INTEGER PRIMARY KEY, hash TEXT NOT NULL UNIQUE, parent INTEGER UNIQUE REFERENCES changes, tree TEXT NOT NULL REFERENCES trees,
  kind TEXT NOT NULL, agent TEXT NOT NULL, model TEXT NOT NULL, task INTEGER REFERENCES tasks, submission INTEGER REFERENCES submissions,
  summary TEXT NOT NULL, why TEXT NOT NULL, rejected TEXT NOT NULL, evidence TEXT NOT NULL, extra TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS change_paths (
  path TEXT NOT NULL, change INTEGER NOT NULL REFERENCES changes, before TEXT, after TEXT, moved_from TEXT,
  PRIMARY KEY (path, change)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS change_paths_change ON change_paths (change);
CREATE TABLE IF NOT EXISTS tasks (
  id INTEGER PRIMARY KEY, title TEXT NOT NULL, spec TEXT NOT NULL, accept TEXT NOT NULL, priority INTEGER NOT NULL,
  state TEXT NOT NULL, assignee TEXT, created_by TEXT NOT NULL, paths TEXT NOT NULL, result TEXT NOT NULL,
  at INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS task_needs (
  task INTEGER NOT NULL REFERENCES tasks, needs INTEGER NOT NULL REFERENCES tasks, PRIMARY KEY (task, needs)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS workspaces (
  id INTEGER PRIMARY KEY, agent TEXT NOT NULL, task INTEGER NOT NULL REFERENCES tasks, state TEXT NOT NULL,
  base_change INTEGER NOT NULL REFERENCES changes, base_tree TEXT NOT NULL, tree TEXT NOT NULL, checkpoint INTEGER,
  note TEXT NOT NULL, conflicts TEXT NOT NULL, at INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS workspaces_state ON workspaces (state);
CREATE TABLE IF NOT EXISTS workspace_paths (
  workspace INTEGER NOT NULL REFERENCES workspaces, path TEXT NOT NULL, PRIMARY KEY (workspace, path)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS workspace_paths_path ON workspace_paths (path);
CREATE TABLE IF NOT EXISTS checkpoints (
  id INTEGER PRIMARY KEY, workspace INTEGER NOT NULL REFERENCES workspaces, parent INTEGER REFERENCES checkpoints,
  base_change INTEGER NOT NULL, base_tree TEXT NOT NULL, tree TEXT NOT NULL, conflicts TEXT NOT NULL, note TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS checkpoints_workspace ON checkpoints (workspace);
CREATE TABLE IF NOT EXISTS submissions (
  id INTEGER PRIMARY KEY, workspace INTEGER NOT NULL REFERENCES workspaces, agent TEXT NOT NULL, model TEXT NOT NULL,
  task INTEGER NOT NULL REFERENCES tasks, kind TEXT NOT NULL, base_change INTEGER NOT NULL, base_tree TEXT NOT NULL, tree TEXT NOT NULL,
  summary TEXT NOT NULL, why TEXT NOT NULL, rejected TEXT NOT NULL, closes INTEGER NOT NULL, state TEXT NOT NULL,
  detail TEXT NOT NULL, extra TEXT NOT NULL, change INTEGER REFERENCES changes, at INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS submissions_state ON submissions (state);
CREATE TABLE IF NOT EXISTS reviews (
  id INTEGER PRIMARY KEY, submission INTEGER NOT NULL REFERENCES submissions, agent TEXT NOT NULL, role TEXT NOT NULL, model TEXT NOT NULL,
  verdict TEXT NOT NULL, body TEXT NOT NULL, findings TEXT NOT NULL, at INTEGER NOT NULL, UNIQUE (submission, agent));
CREATE TABLE IF NOT EXISTS check_runs (
  id INTEGER PRIMARY KEY, tree TEXT NOT NULL, name TEXT NOT NULL, run TEXT NOT NULL, ok INTEGER NOT NULL,
  detail TEXT NOT NULL, output TEXT NOT NULL, ms INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS check_runs_tree ON check_runs (tree);
CREATE TABLE IF NOT EXISTS plans (
  id INTEGER PRIMARY KEY, agent TEXT NOT NULL, workspace INTEGER NOT NULL REFERENCES workspaces, pattern TEXT NOT NULL,
  exclusive INTEGER NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS promises (
  id INTEGER PRIMARY KEY, agent TEXT NOT NULL, workspace INTEGER REFERENCES workspaces, task INTEGER REFERENCES tasks, path TEXT NOT NULL,
  code TEXT NOT NULL, note TEXT NOT NULL, state TEXT NOT NULL, told TEXT NOT NULL, change INTEGER REFERENCES changes, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY, sender TEXT NOT NULL, target TEXT NOT NULL, task INTEGER REFERENCES tasks, kind TEXT NOT NULL,
  body TEXT NOT NULL, reply_to INTEGER REFERENCES messages, refs TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS receipts (
  agent TEXT NOT NULL, message INTEGER NOT NULL REFERENCES messages, read INTEGER, PRIMARY KEY (agent, message)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS notes (
  id INTEGER PRIMARY KEY, agent TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, paths TEXT NOT NULL,
  task INTEGER REFERENCES tasks, replaced_by INTEGER REFERENCES notes, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS presence (
  agent TEXT PRIMARY KEY, role TEXT NOT NULL, model TEXT NOT NULL, seen INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS warned (key TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY, at INTEGER NOT NULL, type TEXT NOT NULL, agent TEXT NOT NULL, ref TEXT NOT NULL, text TEXT NOT NULL);
`;

/** One project: code, history, tasks, reviews and conversations, all in a single SQLite file. */
export class Repo {
  readonly name: string;
  readonly db: Db;
  readonly objects: Objects;
  #bus = new EventEmitter().setMaxListeners(0);
  #ring = false;

  constructor(name: string, file: string) {
    this.name = name;
    this.db = new Db(file, OBJECT_SCHEMA + SCHEMA);
    this.objects = new Objects(this.db);
    if (!this.db.get('SELECT 1 FROM changes')) {
      this.addChange({
        kind: 'init', tree: EMPTY_TREE, agent: { name: 'hub', role: 'human', model: '' },
        summary: `Create ${name}`, why: '',
      });
    }
  }

  get policy(): Policy {
    const row = this.db.get<{ value: string }>(`SELECT value FROM meta WHERE key = 'policy'`);
    return row ? { ...DEFAULT_POLICY, ...(JSON.parse(row.value) as Policy) } : DEFAULT_POLICY;
  }

  setPolicy(patch: Record<string, unknown>): Policy {
    const policy = updatePolicy(this.policy, patch);
    this.db.run(`INSERT OR REPLACE INTO meta VALUES ('policy', ?)`, JSON.stringify(policy));
    return policy;
  }

  /** Records what happened and wakes everyone who is waiting. */
  event(type: string, agent: string, ref: string, text = '') {
    this.db.run('INSERT INTO events (at, type, agent, ref, text) VALUES (?, ?, ?, ?, ?)', Date.now(), type, agent, ref, text);
    if (this.#ring) return;
    this.#ring = true;
    // After the current transaction, so nobody wakes up to data that isn't there yet.
    queueMicrotask(() => {
      this.#ring = false;
      this.#bus.emit('event');
    });
  }

  /** Calls `fn` after every event. */
  listen(fn: () => void) {
    this.#bus.on('event', fn);
    return () => void this.#bus.off('event', fn);
  }

  /** Waits until `check` finds something, or the time is up. Costs nothing while waiting. */
  async until<T>(check: () => T | undefined, seconds: number, signal?: AbortSignal): Promise<T | undefined> {
    const deadline = Date.now() + seconds * 1000;
    for (;;) {
      // `check` may claim something, so it must not run for a caller that has hung up.
      if (signal?.aborted) return undefined;
      const found = check();
      const left = deadline - Date.now();
      if (found !== undefined || left <= 0) return found;
      await new Promise<void>((resolve) => {
        const wake = () => {
          clearTimeout(timer);
          this.#bus.off('event', wake);
          signal?.removeEventListener('abort', wake);
          resolve();
        };
        // setTimeout can't count past about 24 days.
        const timer = setTimeout(wake, Math.min(left, 2 ** 31 - 1));
        this.#bus.once('event', wake);
        signal?.addEventListener('abort', wake, { once: true });
      });
    }
  }

  // --- Presence ---

  touch(agent: Agent) {
    this.db.run('INSERT OR REPLACE INTO presence VALUES (?, ?, ?, ?)', agent.name, agent.role, agent.model, Date.now());
  }

  /** Agents heard from after this moment count as alive. */
  aliveSince(): number {
    return Date.now() - this.policy.agent_timeout_min * 60_000;
  }

  online(): (Agent & { seen: number })[] {
    return this.db.all(
      'SELECT agent AS name, role, model, seen FROM presence WHERE seen > ? ORDER BY seen DESC', this.aliveSince(),
    );
  }

  // --- Rows by id ---

  #row<T>(table: string, kind: IdKind, n: number): T {
    const row = this.db.get<T>(`SELECT * FROM ${table} WHERE id = ?`, n);
    return row ?? fail('not_found', `There is no ${id(kind, n)} in ${this.name}.`, { status: 404 });
  }
  task = (n: number) => this.#row<TaskRow>('tasks', 'T', n);
  workspace = (n: number) => this.#row<WorkspaceRow>('workspaces', 'W', n);
  submission = (n: number) => this.#row<SubmissionRow>('submissions', 'S', n);
  change = (n: number) => this.#row<ChangeRow>('changes', 'C', n);
  message = (n: number) => this.#row<MessageRow>('messages', 'M', n);
  note = (n: number) => this.#row<NoteRow>('notes', 'N', n);
  promise = (n: number) => this.#row<PromiseRow>('promises', 'P', n);

  head(): ChangeRow {
    return this.db.get<ChangeRow>('SELECT * FROM changes ORDER BY id DESC LIMIT 1')!;
  }

  // --- History ---

  /** Appends to trunk. History is one line, and each change's hash covers all before it. */
  addChange(input: {
    kind: ChangeRow['kind']; tree: string; agent: Agent; summary: string; why: string; rejected?: string;
    task?: number; submission?: number; evidence?: object; extra?: object; at?: number;
  }): ChangeRow {
    return this.db.tx(() => {
      const parent = this.db.get<ChangeRow>('SELECT * FROM changes ORDER BY id DESC LIMIT 1');
      const row = {
        parent: parent?.id ?? null, tree: input.tree, kind: input.kind, agent: input.agent.name, model: input.agent.model,
        task: input.task ?? null, submission: input.submission ?? null, summary: input.summary, why: input.why,
        rejected: input.rejected ?? '', evidence: JSON.stringify(input.evidence ?? {}), extra: JSON.stringify(input.extra ?? {}),
        at: input.at ?? Date.now(),
      };
      const n = this.db.run(
        `INSERT INTO changes (hash, parent, tree, kind, agent, model, task, submission, summary, why, rejected, evidence, extra, at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        hashChange(parent?.hash ?? '', row), row.parent, row.tree, row.kind, row.agent, row.model, row.task, row.submission,
        row.summary, row.why, row.rejected, row.evidence, row.extra, row.at,
      ).id;
      const deltas = this.objects.diff(parent?.tree ?? EMPTY_TREE, input.tree);
      const moved = renames(this.objects, deltas);
      for (const d of deltas) {
        this.db.run(
          'INSERT INTO change_paths VALUES (?, ?, ?, ?, ?)',
          d.path, n, d.before?.hash ?? null, d.after?.hash ?? null, moved.get(d.path) ?? null,
        );
      }
      return this.change(n);
    });
  }

  changedPaths(change: number): string[] {
    return this.db.all<{ path: string }>('SELECT path FROM change_paths WHERE change = ? ORDER BY path', change).map((r) => r.path);
  }

  /** What landed on a path after a given change, newest first. */
  landedOn(path: string, after: number): ChangeRow[] {
    return this.db.all(
      'SELECT c.* FROM change_paths p JOIN changes c ON c.id = p.change WHERE p.path = ? AND c.id > ? ORDER BY c.id DESC LIMIT 5',
      path, after,
    );
  }

  close() {
    this.db.close();
  }
}

type HashedFields = Pick<ChangeRow, 'tree' | 'kind' | 'agent' | 'model' | 'task' | 'summary' | 'why' | 'rejected' | 'evidence' | 'extra' | 'at'>;

export function hashChange(parentHash: string, c: HashedFields): string {
  const fields = [parentHash, c.tree, c.kind, c.agent, c.model, c.task, c.summary, c.why, c.rejected, c.evidence, c.extra, c.at];
  return createHash('sha256').update(JSON.stringify(fields)).digest('hex');
}
