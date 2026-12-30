import { fail } from './errors.ts';
import { overlaps } from './paths.ts';
import type { Agent, MessageRow, Repo } from './repo.ts';
import { ago, id, num, parseId, short, trim } from './util.ts';

export type Ctx = { repo: Repo; agent: Agent; signal?: AbortSignal };

export const HUB = 'hub';
export const MESSAGE_KINDS = ['info', 'question', 'request', 'blocker'];

/** Delivers a message to inboxes. */
export function tell(repo: Repo, to: Iterable<string>, m: {
  from?: string; target?: string; kind?: string; body: string; task?: number; replyTo?: number; refs?: string[];
}): number {
  const readers = [...new Set(to)];
  const n = repo.db.run(
    'INSERT INTO messages (sender, target, task, kind, body, reply_to, refs, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
    m.from ?? HUB, m.target ?? readers.join(', '), m.task ?? null, m.kind ?? 'info', m.body, m.replyTo ?? null,
    JSON.stringify(m.refs ?? []), Date.now(),
  ).id;
  for (const reader of readers) repo.db.run('INSERT INTO receipts VALUES (?, ?, NULL)', reader, n);
  repo.event('message', m.from ?? HUB, id('M', n), short(m.body, 200));
  return n;
}

export const viewMessage = (m: MessageRow) => trim({
  id: id('M', m.id), from: m.sender, to: m.target, kind: m.kind, body: m.body,
  reply_to: m.reply_to && id('M', m.reply_to), task: m.task && id('T', m.task),
  refs: JSON.parse(m.refs) as string[], ago: ago(m.at),
});

/** Agents with unlanded work on a path, or a lease over it, then whoever last changed it. */
function aroundPath(repo: Repo, path: string): string[] {
  const near = new Set<string>();
  const changed = repo.db.all<{ agent: string; path: string }>(
    `SELECT w.agent, p.path FROM workspace_paths p JOIN workspaces w ON w.id = p.workspace WHERE w.state = 'active'`,
  );
  for (const row of changed) if (overlaps(path, row.path)) near.add(row.agent);
  for (const lease of repo.db.all<{ agent: string; pattern: string }>('SELECT agent, pattern FROM leases')) {
    if (overlaps(path, lease.pattern)) near.add(lease.agent);
  }
  const last = repo.db.get<{ agent: string }>(
    'SELECT c.agent FROM change_paths p JOIN changes c ON c.id = p.change WHERE p.path = ? ORDER BY c.id DESC LIMIT 1', path,
  );
  if (last) near.add(last.agent);
  const known = new Set(repo.db.all<{ agent: string }>('SELECT agent FROM presence').map((r) => r.agent));
  return [...near].filter((name) => known.has(name));
}

function audience(repo: Repo, to: string): { readers: string[]; target: string; task?: number } {
  const everyone = repo.db.all<{ agent: string; role: string }>('SELECT agent, role FROM presence');
  const name = to.trim().replace(/^@/, '');
  if (name === 'all') return { readers: repo.online().map((a) => a.name), target: 'all' };
  if (name === 'human') return { readers: everyone.filter((a) => a.role === 'human').map((a) => a.agent), target: 'human' };
  if (everyone.some((a) => a.agent === name)) return { readers: [name], target: name };
  const ref = parseId(name);
  if (ref?.kind === 'T') {
    const task = repo.task(ref.n);
    const talked = repo.db.all<{ sender: string }>('SELECT DISTINCT sender FROM messages WHERE task = ?', task.id);
    const readers = [task.assignee, task.created_by, ...talked.map((r) => r.sender)].filter((a): a is string => !!a && a !== HUB);
    return { readers, target: id('T', task.id), task: task.id };
  }
  if (name.includes('/') || name.includes('.')) return { readers: aroundPath(repo, name), target: name };
  fail('unknown_recipient', `Nobody here is called "${to}".`, {
    next: [`Send to an agent (${repo.online().map((a) => a.name).join(', ') || 'none online'}), a task id, a path, "all" or "human".`],
  });
}

export async function say(ctx: Ctx, a: {
  to?: string; body: string; kind?: string; reply_to?: string; refs?: string[]; wait_s?: number;
}) {
  const { repo, agent } = ctx;
  if (!a.body.trim()) fail('empty_message', 'The message has no body.');
  const sent = repo.db.tx(() => {
    const original = a.reply_to ? repo.message(num('M', a.reply_to)) : undefined;
    if (!a.to && !original) fail('no_recipient', 'Say who it is for with "to", or answer a message with "reply_to".');
    const goal = a.to
      ? audience(repo, a.to)
      : { readers: [original!.sender], target: original!.sender, task: original!.task ?? undefined };
    const readers = [...new Set(goal.readers)].filter((name) => name !== agent.name && name !== HUB);
    const n = tell(repo, readers, {
      from: agent.name, target: goal.target, kind: a.kind, body: a.body, replyTo: original?.id, refs: a.refs,
      task: goal.task ?? original?.task ?? undefined,
    });
    return { n, readers, task: goal.task };
  });
  const online = new Set(repo.online().map((o) => o.name));
  const result = {
    message: id('M', sent.n),
    delivered_to: sent.readers,
    offline: sent.readers.filter((name) => !online.has(name)),
    ...(!sent.readers.length && {
      note: sent.task ? 'Nobody is on this task now. Whoever takes it will see the message.' : 'Nobody matched, so nobody will read this.',
    }),
  };
  if (!a.wait_s) return trim(result);
  const reply = await repo.until(
    () => repo.db.get<MessageRow>('SELECT * FROM messages WHERE reply_to = ? AND sender <> ? ORDER BY id LIMIT 1', sent.n, agent.name),
    a.wait_s, ctx.signal,
  );
  if (!reply) return trim({ ...result, reply: 'none yet', next: ['Carry on. The reply will show up in your inbox.'] });
  markRead(repo, agent.name, [reply.id]);
  return trim({ ...result, reply: viewMessage(reply) });
}

export function markRead(repo: Repo, agent: string, messages: number[]) {
  for (const n of messages) {
    repo.db.run('UPDATE receipts SET read = ? WHERE agent = ? AND message = ? AND read IS NULL', Date.now(), agent, n);
  }
}

const unreadRows = (repo: Repo, agent: string, limit: number) => repo.db.all<MessageRow>(
  'SELECT m.* FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ? AND r.read IS NULL ORDER BY m.id LIMIT ?',
  agent, limit,
);

export async function inbox(ctx: Ctx, a: { wait_s?: number }) {
  const { repo, agent } = ctx;
  const rows = await repo.until(() => {
    const found = unreadRows(repo, agent.name, 30);
    return found.length ? found : undefined;
  }, a.wait_s ?? 0, ctx.signal) ?? [];
  markRead(repo, agent.name, rows.map((m) => m.id));
  return { messages: rows.map(viewMessage), ...trim({ more: unread(repo, agent.name).unread || undefined }) };
}

export function unread(repo: Repo, agent: string): { unread: number; latest?: string } {
  const count = repo.db.get<{ n: number }>('SELECT count(*) AS n FROM receipts WHERE agent = ? AND read IS NULL', agent)!.n;
  if (!count) return { unread: 0 };
  const last = repo.db.get<MessageRow>(
    'SELECT m.* FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ? AND r.read IS NULL ORDER BY m.id DESC LIMIT 1',
    agent,
  )!;
  return { unread: count, latest: `${last.sender} (${last.kind}): ${short(last.body, 160)}` };
}
