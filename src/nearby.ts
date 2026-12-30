import { fail } from './errors.ts';
import { mergeFile, type Labels, type MergeOptions } from './merge.ts';
import { sameFile, type FileRef } from './objects.ts';
import { cleanPattern, covers, overlaps } from './paths.ts';
import type { ChangeRow, LeaseRow, Repo, WorkspaceRow } from './repo.ts';
import { tell, type Ctx } from './talk.ts';
import { ago, id, short, some, trim } from './util.ts';

// --- Leases ---

/** Leases of other agents that still count: the holder is alive and time isn't up. */
function othersLeases(repo: Repo, agent: string): LeaseRow[] {
  return repo.db.all(
    `SELECT l.* FROM leases l JOIN presence p ON p.agent = l.agent
     WHERE l.agent <> ? AND p.seen > ? AND (l.expires IS NULL OR l.expires > ?)`,
    agent, repo.aliveSince(), Date.now(),
  );
}

export const viewLease = (l: LeaseRow) => trim({
  agent: l.agent, paths: l.pattern, mode: l.mode, reason: l.reason, ago: ago(l.at),
  expires_in: l.expires ? ago(Date.now(), l.expires) : undefined,
});

/** Exclusive leases of others that keep this agent from landing these paths. */
export function keptOut(repo: Repo, agent: string, paths: string[]): LeaseRow[] {
  return othersLeases(repo, agent).filter((l) => l.mode === 'exclusive' && paths.some((p) => covers(l.pattern, p)));
}

export function addLeases(repo: Repo, l: {
  agent: string; workspace?: number; patterns: string[]; mode: LeaseRow['mode']; reason: string; minutes?: number;
}) {
  const now = Date.now();
  for (const pattern of new Set(l.patterns)) {
    repo.db.run('DELETE FROM leases WHERE agent = ? AND pattern = ?', l.agent, pattern);
    repo.db.run(
      'INSERT INTO leases (agent, workspace, pattern, mode, reason, at, expires) VALUES (?, ?, ?, ?, ?, ?, ?)',
      l.agent, l.workspace ?? null, pattern, l.mode, l.reason, now, l.minutes ? now + l.minutes * 60_000 : null,
    );
  }
}

export function lease(ctx: Ctx, a: { paths: string[]; mode?: LeaseRow['mode']; reason: string; minutes?: number }) {
  const { repo, agent } = ctx;
  const patterns = a.paths.map(cleanPattern);
  const mode = a.mode ?? 'intent';
  return repo.db.tx(() => {
    const rivals = othersLeases(repo, agent.name).filter((l) => patterns.some((p) => overlaps(p, l.pattern)));
    const near = nearby(repo, agent.name, patterns);
    const refused = rivals.some((l) => l.mode === 'exclusive') || (mode === 'exclusive' && near.length > 0);
    if (refused) {
      const names = [...new Set(near.map((n) => n.agent))];
      fail('lease_refused', `${some(names)} ${names.length > 1 ? 'are' : 'is'} already working there.`, {
        status: 409, data: { nearby: near },
        next: [
          `Ask them: say with to="${names[0]}", kind="question" and wait_s=50.`,
          ...(mode === 'exclusive' ? ['Take an intent lease instead. It never blocks anyone, and merging handles most overlaps.'] : []),
        ],
      });
    }
    const workspace = repo.db.get<{ id: number }>(
      `SELECT id FROM workspaces WHERE agent = ? AND state = 'active' ORDER BY updated DESC LIMIT 1`, agent.name,
    )?.id;
    // Tied to the work it is for, so it ends when that lands, unless it has its own end time.
    addLeases(repo, { agent: agent.name, workspace: a.minutes ? undefined : workspace, patterns, mode, reason: a.reason, minutes: a.minutes });
    repo.event('lease', agent.name, patterns.join(', '), `${mode}: ${a.reason}`);
    return trim({ leased: patterns, mode, nearby: near });
  });
}

export function release(ctx: Ctx, a: { paths?: string[] }) {
  const { repo, agent } = ctx;
  const patterns = a.paths?.map(cleanPattern);
  const mine = repo.db.all<LeaseRow>('SELECT * FROM leases WHERE agent = ?', agent.name);
  const gone = mine.filter((l) => !patterns || patterns.some((p) => p === l.pattern || covers(p, l.pattern)));
  for (const l of gone) repo.db.run('DELETE FROM leases WHERE id = ?', l.id);
  if (gone.length) repo.event('release', agent.name, gone.map((l) => l.pattern).join(', '));
  return { released: gone.map((l) => l.pattern) };
}

// --- Who else is here ---

export type Neighbour = { agent: string; task?: string; workspace?: string; editing?: string[]; lease?: string };

/** Other agents with unlanded edits or leases that touch any of these patterns. */
export function nearby(repo: Repo, agent: string, patterns: string[]): Neighbour[] {
  if (!patterns.length) return [];
  const touches = (path: string) => patterns.some((p) => overlaps(p, path));
  const found = new Map<string, Neighbour>();
  const rows = repo.db.all<{ workspace: number; agent: string; task: number; title: string; path: string | null }>(
    `SELECT w.id AS workspace, w.agent, w.task, t.title, p.path FROM workspaces w
     JOIN tasks t ON t.id = w.task LEFT JOIN workspace_paths p ON p.workspace = w.id
     WHERE w.state = 'active' AND w.agent <> ?`, agent,
  );
  const working = new Map(rows.map((r) => [r.agent, r]));
  const entry = (name: string): Neighbour => {
    let n = found.get(name);
    if (!n) {
      const w = working.get(name);
      n = { agent: name, ...(w && { task: `${id('T', w.task)} ${w.title}`, workspace: id('W', w.workspace) }) };
      found.set(name, n);
    }
    return n;
  };
  for (const row of rows) if (row.path && touches(row.path)) (entry(row.agent).editing ??= []).push(row.path);
  for (const l of othersLeases(repo, agent)) {
    if (!touches(l.pattern)) continue;
    const n = entry(l.agent);
    const text = `${l.mode} on ${l.pattern}${l.reason ? `: ${l.reason}` : ''}`;
    n.lease = n.lease ? `${n.lease}; ${text}` : text;
  }
  return [...found.values()];
}

// --- Conflicts seen coming ---

export function mergeOptions(repo: Repo, w: { agent: string; task: number; base_change: number }): Required<MergeOptions> {
  const policy = repo.policy;
  const mine = `${w.agent}, ${id('T', w.task)} ${short(repo.task(w.task).title, 60)}`;
  return {
    // Keeping both additions is a guess. It is only made when checks can catch a wrong one.
    keepBoth: policy.keep_both && policy.checks.length > 0,
    labels: (path): Labels => {
      const last = repo.landedOn(path, w.base_change)[0];
      return { yours: mine, trunk: last ? `${id('C', last.id)} by ${last.agent}, ${short(last.summary, 60)}` : 'landed' };
    },
  };
}

/** Where two versions of a file can't be merged: a line number in the first, or 'whole file'. */
function clash(repo: Repo, base: FileRef | null, mine: FileRef | null, theirs: FileRef | null, keepBoth: boolean): string | null {
  if (sameFile(mine, theirs) || sameFile(base, mine) || sameFile(base, theirs)) return null;
  if (!mine || !theirs) return 'one side deletes it';
  const m = mergeFile(repo.objects, base, mine, theirs, { keepBoth });
  if (m.binary) return 'whole file';
  return m.regions.length ? `line ${m.regions[0]!.your_line}` : null;
}

export type Overlap = {
  agent: string; workspace: string; task: string; same_files: string[];
  /** Files where the edits collide, with where. Empty means the edits merge cleanly so far. */
  will_conflict?: string[];
};

/** Compares a workspace with every other agent's unlanded work, line by line. */
export function radar(repo: Repo, w: WorkspaceRow): Overlap[] {
  const shared = repo.db.all<{ workspace: number; path: string }>(
    `SELECT o.workspace, o.path FROM workspace_paths m JOIN workspace_paths o ON o.path = m.path AND o.workspace <> m.workspace
     JOIN workspaces w ON w.id = o.workspace WHERE m.workspace = ? AND w.state = 'active' AND w.agent <> ? ORDER BY o.path`,
    w.id, w.agent,
  );
  const { keepBoth } = mergeOptions(repo, w);
  return [...Map.groupBy(shared, (s) => s.workspace)].map(([n, rows]) => {
    const other = repo.workspace(n);
    // The older base is the last version both started from.
    const base = other.base_change < w.base_change ? other.base_tree : w.base_tree;
    const collisions = rows.slice(0, 25).flatMap(({ path }) => {
      const [b, mine, theirs] = [base, w.tree, other.tree].map((tree) => repo.objects.file(tree, path)) as (FileRef | null)[];
      const where = clash(repo, b!, mine!, theirs!, keepBoth);
      return where ? [`${path} (${where})`] : [];
    });
    return trim({
      agent: other.agent, workspace: id('W', n), task: `${id('T', other.task)} ${repo.task(other.task).title}`,
      same_files: rows.map((r) => r.path), will_conflict: collisions,
    }) as Overlap;
  });
}

/** Tells the other side about a collision once, so both know, not only whoever saved last. */
export function warnOthers(repo: Repo, w: WorkspaceRow, overlapsFound: Overlap[]) {
  for (const o of overlapsFound) {
    const fresh = (o.will_conflict ?? []).filter((where) => {
      const pair = [id('W', w.id), o.workspace].sort().join('+');
      return repo.db.run('INSERT OR IGNORE INTO warned VALUES (?)', `${pair} ${where.split(' (')[0]}`).changes > 0;
    });
    if (!fresh.length) continue;
    tell(repo, [o.agent], {
      kind: 'info', refs: [id('W', w.id), o.workspace],
      body: `${w.agent} is changing the same lines as you in ${some(fresh)}, for ${id('T', w.task)} "${repo.task(w.task).title}". `
        + `Look at their edits with diff ref=${id('W', w.id)}, and agree who changes what with say to=${w.agent}.`,
    });
  }
}

export const viewChange = (c: ChangeRow) => trim({
  change: id('C', c.id), by: c.agent, task: c.task && id('T', c.task), summary: c.summary, why: c.why, rejected: c.rejected, ago: ago(c.at),
});

/** What landed since this workspace last synced, and whether it touches the same files. */
export function trunkNews(repo: Repo, w: WorkspaceRow) {
  const behind = repo.db.get<{ n: number }>('SELECT count(*) AS n FROM changes WHERE id > ?', w.base_change)!.n;
  if (!behind) return undefined;
  const rows = repo.db.all<{ path: string; change: number }>(
    `SELECT p.path, max(p.change) AS change FROM change_paths p JOIN workspace_paths m ON m.path = p.path
     WHERE m.workspace = ? AND p.change > ? GROUP BY p.path ORDER BY p.path`, w.id, w.base_change,
  );
  const { keepBoth } = mergeOptions(repo, w);
  const head = repo.head().tree;
  const collisions = rows.slice(0, 25).flatMap(({ path }) => {
    const [b, mine, trunk] = [w.base_tree, w.tree, head].map((tree) => repo.objects.file(tree, path)) as (FileRef | null)[];
    const where = clash(repo, b!, mine!, trunk!, keepBoth);
    return where ? [`${path} (${where})`] : [];
  });
  return trim({
    behind,
    touched_your_files: [...new Set(rows.map((r) => r.change))].map((n) => {
      const c = repo.change(n);
      return `${id('C', n)} by ${c.agent}: ${c.summary} (${some(rows.filter((r) => r.change === n).map((r) => r.path))})`;
    }),
    will_conflict: collisions,
  });
}
