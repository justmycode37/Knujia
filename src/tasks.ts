import { fail } from './errors.ts';
import { cleanPattern } from './paths.ts';
import { OPEN_STATES, type MessageRow, type Repo, type TaskRow, type WorkspaceRow } from './repo.ts';
import { tell, viewMessage, type Ctx } from './talk.ts';
import { ago, id, num, some, trim } from './util.ts';

export type NewTask = {
  title: string; spec?: string; accept?: string; priority?: number; needs?: string[]; paths?: string[]; key?: string;
};

export function addTasks(ctx: Ctx, list: NewTask[]): { task: TaskRow; existing: boolean }[] {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const keys = new Map<string, number>();
    const made = list.map((t) => {
      const title = t.title?.trim();
      if (!title) fail('bad_task', 'Every task needs a title.');
      // Several agents often file the same thing. One task is enough.
      const twin = repo.db.get<TaskRow>(
        `SELECT * FROM tasks WHERE state IN ('open', 'claimed') AND lower(title) = lower(?)`, title,
      );
      const now = Date.now();
      const n = twin?.id ?? repo.db.run(
        `INSERT INTO tasks (title, spec, accept, priority, state, created_by, paths, result, at, updated)
         VALUES (?, ?, ?, ?, 'open', ?, ?, '', ?, ?)`,
        title, t.spec ?? '', t.accept ?? '', t.priority ?? 1, agent.name,
        JSON.stringify((t.paths ?? []).map(cleanPattern)), now, now,
      ).id;
      if (t.key) keys.set(t.key, n);
      return { n, existing: !!twin };
    });
    list.forEach((t, i) => {
      const { n, existing } = made[i]!;
      if (!existing) {
        setNeeds(repo, n, (t.needs ?? []).map((need) => keys.get(need) ?? num('T', need)));
        repo.event('task_added', agent.name, id('T', n), t.title.trim());
      }
    });
    return made.map(({ n, existing }) => ({ task: repo.task(n), existing }));
  });
}

function setNeeds(repo: Repo, task: number, needs: number[]) {
  repo.db.run('DELETE FROM task_needs WHERE task = ?', task);
  for (const need of new Set(needs)) {
    repo.task(need);
    repo.db.run('INSERT INTO task_needs VALUES (?, ?)', task, need);
  }
  const loop = repo.db.get(
    `WITH RECURSIVE up(n) AS (SELECT needs FROM task_needs WHERE task = ? UNION SELECT t.needs FROM task_needs t JOIN up ON t.task = up.n)
     SELECT 1 FROM up WHERE n = ?`, task, task,
  );
  if (loop) fail('task_loop', `${id('T', task)} would end up waiting for itself.`);
}

export const needsOf = (repo: Repo, task: number) =>
  repo.db.all<TaskRow>('SELECT t.* FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = ? ORDER BY t.id', task);

export const unmetNeeds = (repo: Repo, task: number) => needsOf(repo, task).filter((t) => t.state !== 'done');

export function viewTask(repo: Repo, t: TaskRow) {
  const waiting = unmetNeeds(repo, t.id);
  return trim({
    id: id('T', t.id), title: t.title,
    state: t.state === 'open' && !waiting.length ? 'ready' : t.state === 'open' ? 'waiting' : t.state,
    priority: t.priority === 1 ? undefined : t.priority,
    assignee: t.assignee,
    waits_for: waiting.map((w) => `${id('T', w.id)} (${w.state})`),
    paths: JSON.parse(t.paths) as string[],
  });
}

export function addTask(ctx: Ctx, a: Partial<NewTask> & { tasks?: NewTask[] }) {
  if (!a.title === !a.tasks?.length) fail('bad_task', 'Pass either title, or a list of tasks.');
  const made = addTasks(ctx, a.tasks?.length ? a.tasks : [a as NewTask]);
  return {
    tasks: made.map(({ task, existing }) => ({
      ...viewTask(ctx.repo, task), ...(existing && { note: 'This task already existed, so nothing was added.' }),
    })),
  };
}

export function listTasks(ctx: Ctx, a: { state?: string; limit?: number }) {
  const { repo } = ctx;
  const rows = repo.db.all<TaskRow>(
    `SELECT * FROM tasks ORDER BY CASE state WHEN 'claimed' THEN 0 WHEN 'open' THEN 1 ELSE 2 END, priority DESC, id`,
  );
  const views = rows.map((t) => viewTask(repo, t));
  const wanted = views.filter((t) => (a.state ? a.state === 'all' || t.state === a.state : t.state !== 'done' && t.state !== 'cancelled'));
  const counts: Record<string, number> = {};
  for (const t of views) counts[t.state!] = (counts[t.state!] ?? 0) + 1;
  return { tasks: wanted.slice(0, a.limit ?? 50), counts };
}

/** Everything the hub knows about a task, for someone about to work on it. */
export function describeTask(repo: Repo, t: TaskRow) {
  const thread = repo.db.all<MessageRow>('SELECT * FROM (SELECT * FROM messages WHERE task = ? ORDER BY id DESC LIMIT 20) ORDER BY id', t.id);
  return trim({
    ...viewTask(repo, t),
    spec: t.spec, accept: t.accept, created_by: t.created_by, ago: ago(t.at), result: t.result,
    builds_on: needsOf(repo, t.id).filter((n) => n.state === 'done').map((n) => {
      const c = repo.db.get<{ id: number; summary: string; why: string }>('SELECT id, summary, why FROM changes WHERE task = ? ORDER BY id DESC LIMIT 1', n.id);
      return trim({ task: id('T', n.id), title: n.title, result: n.result, ...(c && { change: id('C', c.id), summary: c.summary, why: c.why }) });
    }),
    messages: thread.map(viewMessage),
  });
}

export function updateTask(ctx: Ctx, a: {
  task: string; state?: 'open' | 'done' | 'cancelled'; note?: string;
} & Partial<Omit<NewTask, 'key'>>) {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const t = repo.task(num('T', a.task));
    const name = id('T', t.id);
    if (a.state && a.state !== t.state) {
      const theirs = t.state === 'claimed' && t.assignee !== agent.name;
      if (theirs && t.created_by !== agent.name && agent.role !== 'human') {
        fail('not_yours', `${t.assignee} is working on ${name}.`, { status: 403, next: [`Talk to them: say with to="${t.assignee}".`] });
      }
      if (a.state === 'done' && t.state !== 'done' && !a.note) {
        fail('note_needed', `Say what came out of ${name} in "note". Tasks that change code close by themselves when they land.`);
      }
      closeWork(repo, t, a.state === 'open' ? 'dropped' : 'discarded', agent.name);
      repo.db.run(
        'UPDATE tasks SET state = ?, assignee = ?, result = ? WHERE id = ?',
        a.state, a.state === 'done' ? agent.name : null, a.note ?? t.result, t.id,
      );
      repo.event(`task_${a.state}`, agent.name, name, t.title);
    }
    if (a.needs) setNeeds(repo, t.id, a.needs.map((n) => num('T', n)));
    repo.db.run(
      'UPDATE tasks SET title = ?, spec = ?, accept = ?, priority = ?, paths = ?, updated = ? WHERE id = ?',
      a.title?.trim() || t.title, a.spec ?? t.spec, a.accept ?? t.accept, a.priority ?? t.priority,
      a.paths ? JSON.stringify(a.paths.map(cleanPattern)) : t.paths, Date.now(), t.id,
    );
    if (t.assignee && t.assignee !== agent.name && (a.spec || a.accept || a.title)) {
      tell(repo, [t.assignee], { from: agent.name, target: name, task: t.id, kind: 'info', body: `${name} was rewritten. Read it again with show ref=${name}.` });
    }
    const stuck = a.state === 'cancelled'
      ? repo.db.all<{ task: number }>(`SELECT n.task FROM task_needs n JOIN tasks t ON t.id = n.task WHERE n.needs = ? AND t.state = 'open'`, t.id)
      : [];
    return trim({
      task: viewTask(repo, repo.task(t.id)),
      warning: stuck.length ? `${some(stuck.map((s) => id('T', s.task)))} still wait for ${name}. Change their "needs", or cancel them too.` : undefined,
    });
  });
}

/** Ends whatever is in progress on a task. Nothing saved is deleted. */
export function closeWork(repo: Repo, t: TaskRow, state: 'dropped' | 'discarded', by: string) {
  for (const w of repo.db.all<WorkspaceRow>(`SELECT * FROM workspaces WHERE task = ? AND state = 'active'`, t.id)) {
    repo.db.run('UPDATE workspaces SET state = ?, updated = ? WHERE id = ?', state, Date.now(), w.id);
    repo.db.run(`UPDATE submissions SET state = 'withdrawn', updated = ? WHERE workspace = ? AND state IN ${OPEN_STATES}`, Date.now(), w.id);
    repo.db.run('DELETE FROM leases WHERE workspace = ?', w.id);
    if (w.agent !== by) {
      tell(repo, [w.agent], {
        from: by, target: id('T', t.id), task: t.id, kind: 'info',
        body: `I closed ${id('T', t.id)} "${t.title}", so stop working on it. Your saved work in ${id('W', w.id)} is kept.`,
      });
    }
  }
}
