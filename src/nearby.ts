import { mergeFile, type Labels, type MergeOptions } from './merge.ts';
import { sameFile, type FileRef } from './objects.ts';
import { covers, overlaps } from './paths.ts';
import type { PlanRow, Repo, WorkspaceRow } from './repo.ts';
import { tell } from './talk.ts';
import { id, short, some, trim } from './util.ts';

// --- Plans ---

/** Plans of other agents that still count: the work is open and the agent is alive. */
function othersPlans(repo: Repo, agent: string): PlanRow[] {
  return repo.db.all(
    `SELECT l.* FROM plans l JOIN workspaces w ON w.id = l.workspace JOIN presence p ON p.agent = l.agent
     WHERE l.agent <> ? AND w.state = 'active' AND p.seen > ? ORDER BY l.id`,
    agent, repo.aliveSince(),
  );
}

export function setPlan(repo: Repo, w: WorkspaceRow, patterns: string[], text: string, exclusive = false) {
  repo.db.run('DELETE FROM plans WHERE workspace = ?', w.id);
  for (const pattern of new Set(patterns)) {
    repo.db.run(
      'INSERT INTO plans (agent, workspace, pattern, exclusive, text, at) VALUES (?, ?, ?, ?, ?, ?)',
      w.agent, w.id, pattern, exclusive ? 1 : 0, text, Date.now(),
    );
  }
}

/** Exclusive plans of others that keep this agent from landing these paths. */
export function keptOut(repo: Repo, agent: string, paths: string[]): PlanRow[] {
  return othersPlans(repo, agent).filter((l) => l.exclusive && paths.some((p) => covers(l.pattern, p)));
}

// --- Who else is here ---

export type Neighbour = { agent: string; task: string; workspace: string; plan?: string; exclusive?: true; editing?: string[] };

/** Other agents whose plans or unlanded edits touch any of these patterns. */
export function nearby(repo: Repo, agent: string, patterns: string[]): Neighbour[] {
  if (!patterns.length) return [];
  const touches = (path: string) => patterns.some((p) => overlaps(p, path));
  const found = new Map<number, Neighbour>();
  const entry = (workspace: number): Neighbour => {
    let n = found.get(workspace);
    if (!n) {
      const w = repo.workspace(workspace);
      n = { agent: w.agent, task: `${id('T', w.task)} ${repo.task(w.task).title}`, workspace: id('W', w.id) };
      found.set(workspace, n);
    }
    return n;
  };
  for (const [workspace, rows] of Map.groupBy(othersPlans(repo, agent), (l) => l.workspace)) {
    const here = rows.filter((l) => touches(l.pattern));
    if (!here.length) continue;
    const n = entry(workspace);
    n.plan = `${here.map((l) => l.pattern).join(', ')}: ${here[0]!.text}`;
    if (here.some((l) => l.exclusive)) n.exclusive = true;
  }
  const edited = repo.db.all<{ workspace: number; path: string }>(
    `SELECT p.workspace, p.path FROM workspace_paths p JOIN workspaces w ON w.id = p.workspace
     WHERE w.state = 'active' AND w.agent <> ? ORDER BY p.path`, agent,
  );
  for (const row of edited) if (touches(row.path)) (entry(row.workspace).editing ??= []).push(row.path);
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

/** True the first time it is asked about something, so nobody is told the same thing twice. */
const firstTime = (repo: Repo, key: string) => repo.db.run('INSERT OR IGNORE INTO warned VALUES (?)', key).changes > 0;

/**
 * Tells the other side about a collision once, so both know, not only whoever saved last. When a
 * directory saves by itself nobody reads the reply, so then its own agent is told as well.
 */
export function warnBoth(repo: Repo, w: WorkspaceRow, found: Overlap[], trunk: { will_conflict?: string[] } | undefined, auto: boolean) {
  const advice = (them: string, workspace: string) => `Look at their edits with diff ref=${workspace}, and agree who changes what with say to=${them}.`;
  for (const o of found) {
    const pair = [id('W', w.id), o.workspace].sort().join('+');
    const fresh = (o.will_conflict ?? []).filter((where) => firstTime(repo, `${pair} ${where.split(' (')[0]}`));
    if (!fresh.length) continue;
    const refs = [id('W', w.id), o.workspace];
    tell(repo, [o.agent], {
      refs, body: `${w.agent} is changing the same lines as you in ${some(fresh)}, for ${id('T', w.task)} "${repo.task(w.task).title}". ${advice(w.agent, id('W', w.id))}`,
    });
    if (auto) tell(repo, [w.agent], { refs, body: `You are changing the same lines as ${o.agent} in ${some(fresh)}, who is on ${o.task}. ${advice(o.agent, o.workspace)}` });
  }
  const fresh = auto ? (trunk?.will_conflict ?? []).filter((where) => firstTime(repo, `${id('W', w.id)}+trunk ${where.split(' (')[0]}`)) : [];
  if (fresh.length) tell(repo, [w.agent], { refs: [id('W', w.id)], body: `Your edits collide with what landed on trunk, in ${some(fresh)}. Call sync to merge it now.` });
}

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
