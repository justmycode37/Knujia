import { fail } from './errors.ts';
import { diffTrees, history, notesFor, recentChanges, viewChange, viewDiff, viewNote } from './history.ts';
import { describeSubmission, viewQueue } from './landing.ts';
import { nearby } from './nearby.ts';
import { checkPath, cleanPattern } from './paths.ts';
import { viewPromise } from './promises.ts';
import type { MessageRow, PromiseRow, Repo, SubmissionRow, WorkspaceRow } from './repo.ts';
import { visibleReviews, waitingForReview } from './reviews.ts';
import { viewMessage, type Ctx } from './talk.ts';
import { describeTask, listTasks } from './tasks.ts';
import { ago, id, parseId, short, some, trim } from './util.ts';
import { workspaceFiles } from './work.ts';

const activeOf = (repo: Repo, agent: string) => repo.db.get<WorkspaceRow>(
  `SELECT * FROM workspaces WHERE agent = ? AND state = 'active' ORDER BY updated DESC, id DESC LIMIT 1`, agent,
);

/** Who is here and what they are doing. */
export function viewAgents(repo: Repo) {
  return repo.online().map((a) => {
    const w = activeOf(repo, a.name);
    const files = w ? workspaceFiles(repo, w.id) : [];
    return trim({
      agent: a.name, model: a.model, role: a.role === 'human' ? 'human' : undefined,
      doing: w ? `${id('T', w.task)} ${repo.task(w.task).title}` : undefined, workspace: w && id('W', w.id),
      note: w?.note, editing: files.length ? some(files, 6) : undefined, active: `${ago(a.seen)} ago`,
    });
  });
}

export function status(ctx: Ctx, a: { tasks?: 'open' | 'all' }) {
  const { repo, agent } = ctx;
  const { tasks, counts } = listTasks(ctx, { state: a.tasks === 'all' ? 'all' : undefined });
  return trim({
    project: repo.name, you: agent.name, trunk: viewChange(repo.head()),
    checks: repo.policy.checks.map((c) => c.run), agents: viewAgents(repo), landing: viewQueue(repo),
    waiting_for_your_review: waitingForReview(repo, agent), tasks, task_counts: counts,
  });
}

/** The two snapshots a reference stands for. */
function range(repo: Repo, ref: string): { from: string; to: string } {
  const span = /^(C\d+)\.\.(C\d+)$/i.exec(ref.trim());
  if (span) return { from: treeOf(repo, span[1]!), to: treeOf(repo, span[2]!) };
  const p = parseId(ref);
  if (p?.kind === 'C') {
    const c = repo.change(p.n);
    return { from: c.parent === null ? c.tree : repo.change(c.parent).tree, to: c.tree };
  }
  if (p?.kind === 'S') {
    const s = repo.submission(p.n);
    return { from: s.base_tree, to: s.tree };
  }
  const w = p?.kind === 'W' ? repo.workspace(p.n)
    : p?.kind === 'T' ? repo.db.get<WorkspaceRow>('SELECT * FROM workspaces WHERE task = ? ORDER BY id DESC LIMIT 1', repo.task(p.n).id)
      : activeOf(repo, ref.trim().replace(/^@/, ''));
  if (!w) fail('not_found', `"${ref}" has no changes to show.`, { status: 404, next: ['Use an agent\'s name, or an id such as W3, T4, S5 or C6.'] });
  return { from: w.base_tree, to: w.tree };
}

function treeOf(repo: Repo, ref: string): string {
  return ref.trim().toLowerCase() === 'trunk' ? repo.head().tree : range(repo, ref).to;
}

export function diff(ctx: Ctx, a: { workspace?: string; ref?: string; path?: string }) {
  const { repo } = ctx;
  const ref = a.ref ?? a.workspace;
  if (!ref) fail('no_workspace', 'You have no work in progress.', { next: ['Pass ref: an agent\'s name, or an id such as W3, S5 or C6.'] });
  const { from, to } = range(repo, ref);
  return viewDiff(diffTrees(repo.objects, from, to, a.path && cleanPattern(a.path)));
}

const MAX_CONTENT = 60_000;

export function show(ctx: Ctx, a: { ref: string; path?: string }) {
  const { repo, agent } = ctx;
  if (a.path) {
    const path = checkPath(a.path);
    const file = repo.objects.file(treeOf(repo, a.ref), path);
    if (!file) fail('not_found', `${path} does not exist in ${a.ref}.`, { status: 404 });
    const text = repo.objects.blob(file.hash).toString('utf8');
    return trim({ path, ref: a.ref, cut: text.length > MAX_CONTENT ? `only the first ${MAX_CONTENT} characters` : undefined, content: text.slice(0, MAX_CONTENT) });
  }
  const p = parseId(a.ref);
  switch (p?.kind) {
    case 'T': {
      const t = repo.task(p.n);
      const work = repo.db.all<WorkspaceRow>('SELECT * FROM workspaces WHERE task = ? ORDER BY id', t.id);
      const landings = repo.db.all<SubmissionRow>('SELECT * FROM submissions WHERE task = ? ORDER BY id', t.id);
      return {
        ...describeTask(repo, t),
        ...trim({
          work: work.map((w) => trim({ workspace: id('W', w.id), by: w.agent, state: w.state, note: w.note, files: workspaceFiles(repo, w.id) })),
          landings: landings.map((s) => trim({ submission: id('S', s.id), state: s.state, change: s.change && id('C', s.change), summary: s.summary })),
        }),
      };
    }
    case 'W': {
      const w = repo.workspace(p.n);
      return trim({
        workspace: id('W', w.id), by: w.agent, state: w.state, task: `${id('T', w.task)} ${repo.task(w.task).title}`, note: w.note,
        based_on: id('C', w.base_change), saved: `${ago(w.updated)} ago`, files: workspaceFiles(repo, w.id),
        next: [`See the edits with diff ref=${id('W', w.id)}, or a whole file with show ref=${id('W', w.id)} and path.`],
      });
    }
    case 'S': {
      const s = repo.submission(p.n);
      return { ...describeSubmission(repo, s), ...trim({ reviews: visibleReviews(repo, agent, s) }) };
    }
    case 'C': {
      const c = repo.change(p.n);
      return {
        ...viewChange(c),
        ...trim({
          model: c.model, evidence: JSON.parse(c.evidence) as object, ...(JSON.parse(c.extra) as object), files: repo.changedPaths(c.id),
        }),
      };
    }
    case 'M': {
      const m = repo.message(p.n);
      const replies = repo.db.all<MessageRow>('SELECT * FROM messages WHERE reply_to = ? ORDER BY id', m.id);
      return trim({ ...viewMessage(m), answers: m.reply_to ? viewMessage(repo.message(m.reply_to)) : undefined, replies: replies.map(viewMessage) });
    }
    case 'N': return viewNote(repo.note(p.n), 20_000);
    case 'P': return viewPromise(repo.promise(p.n));
    case 'K': fail('bad_ref', 'Checkpoints belong to your own work. Go back to one with undo to="K…".');
  }
  if (repo.db.get('SELECT 1 FROM presence WHERE agent = ?', a.ref)) {
    const w = activeOf(repo, a.ref);
    if (w) return show(ctx, { ref: id('W', w.id) });
  }
  return aboutPath(repo, agent.name, a.ref);
}

/** Everything known about a file or directory. */
function aboutPath(repo: Repo, agent: string, path: string) {
  const pattern = cleanPattern(path);
  const promises = repo.db.all<PromiseRow>(`SELECT * FROM promises WHERE state IN ('open', 'kept') AND path = ? ORDER BY id DESC LIMIT 10`, pattern);
  const changes = repo.objects.file(repo.head().tree, pattern)
    ? (history({ repo, agent: { name: agent, role: 'agent', model: '' } }, { path: pattern, limit: 5 }) as { changes: unknown[] }).changes
    : recentChanges(repo, [pattern], 5);
  const found = trim({ working_here: nearby(repo, agent, [pattern]), promises: promises.map(viewPromise), notes: notesFor(repo, [pattern]), changes });
  if (!Object.keys(found).length) {
    fail('not_found', `Nothing is known about "${short(path, 100)}".`, { status: 404, next: ['Pass an id (T4, W3, S5, C6, M7, N8, P9), an agent\'s name or a path.'] });
  }
  return { path: pattern, ...found };
}
