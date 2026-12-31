import { fail } from './errors.ts';
import { diffTrees, notesFor, viewDiff } from './history.ts';
import type { Agent, Repo, ReviewRow, SubmissionRow } from './repo.ts';
import { tell, type Ctx } from './talk.ts';
import { ago, id, num, short, some, trim } from './util.ts';

export type Finding = { path?: string; line?: number; body: string };

/** A review that was started and not finished is offered to others after this long. */
const REVIEW_MS = 10 * 60_000;

const reviewsOf = (repo: Repo, s: SubmissionRow) =>
  repo.db.all<ReviewRow>('SELECT * FROM reviews WHERE submission = ? ORDER BY id', s.id);

function mayReview(repo: Repo, who: Pick<Agent, 'name' | 'role' | 'model'>, s: SubmissionRow): boolean {
  if (who.name === s.agent) return false;
  if (who.role === 'human' || repo.policy.reviewers === 'any') return true;
  return !!who.model && who.model.toLowerCase() !== s.model.toLowerCase();
}

export function isApproved(repo: Repo, s: SubmissionRow): boolean {
  const { approvals } = repo.policy;
  if (!approvals) return true;
  const yes = reviewsOf(repo, s).filter((r) => r.verdict === 'approve' && mayReview(repo, { ...r, name: r.agent }, s));
  return yes.length >= approvals || yes.some((r) => r.role === 'human');
}

export const viewReview = (r: ReviewRow) => trim({
  by: r.agent, model: r.model, verdict: r.verdict, body: r.body, findings: JSON.parse(r.findings) as Finding[], ago: ago(r.at),
});

/** The reviews this agent may see. Verdicts stay hidden from reviewers who haven't given theirs. */
export function visibleReviews(repo: Repo, agent: Agent, s: SubmissionRow) {
  const all = reviewsOf(repo, s).filter((r) => r.verdict !== 'pending');
  const own = all.some((r) => r.agent === agent.name);
  const hide = repo.policy.blind_reviews && s.state === 'awaiting_review' && !own && agent.role !== 'human' && s.agent !== agent.name;
  return hide && all.length ? { hidden: `${all.length} other review(s). You will see them after you give yours.` } : all.map(viewReview);
}

/** Submissions this agent could review now, oldest first. */
export function reviewable(repo: Repo, agent: Agent): SubmissionRow[] {
  const { approvals } = repo.policy;
  return repo.db.all<SubmissionRow>(`SELECT * FROM submissions WHERE state = 'awaiting_review' ORDER BY id`).filter((s) => {
    if (!mayReview(repo, agent, s)) return false;
    const reviews = reviewsOf(repo, s);
    if (reviews.some((r) => r.agent === agent.name)) return reviews.some((r) => r.agent === agent.name && r.verdict === 'pending');
    const taken = reviews.filter((r) => r.verdict !== 'comment' && (r.verdict !== 'pending' || r.at > Date.now() - REVIEW_MS));
    return taken.length < approvals;
  });
}

export async function reviewNext(ctx: Ctx, a: { submission?: string; wait_s?: number }) {
  const { repo, agent } = ctx;
  const s = a.submission
    ? repo.submission(num('S', a.submission))
    : await repo.until(() => reviewable(repo, agent)[0], a.wait_s ?? 0, ctx.signal);
  if (!s) return { submission: null, message: 'Nothing needs your review.' };
  if (!mayReview(repo, agent, s)) {
    fail('cannot_review', s.agent === agent.name ? 'You can\'t review your own work.' : 'This project wants reviews from a different model than the author\'s.', { status: 403 });
  }
  if (s.state === 'awaiting_review') {
    repo.db.run(
      `INSERT INTO reviews (submission, agent, role, model, verdict, body, findings, at) VALUES (?, ?, ?, ?, 'pending', '', '[]', ?)
       ON CONFLICT (submission, agent) DO UPDATE SET at = excluded.at WHERE verdict = 'pending'`,
      s.id, agent.name, agent.role, agent.model, Date.now(),
    );
    repo.event('reviewing', agent.name, id('S', s.id));
  }
  const task = repo.task(s.task);
  const files = diffTrees(repo.objects, s.base_tree, s.tree);
  // A second look only needs what changed since the first.
  const earlier = repo.db.get<SubmissionRow>(
    `SELECT s.* FROM submissions s JOIN reviews r ON r.submission = s.id
     WHERE s.workspace = ? AND s.id < ? AND r.agent = ? AND r.verdict <> 'pending' ORDER BY s.id DESC LIMIT 1`, s.workspace, s.id, agent.name,
  );
  const mine = earlier && reviewsOf(repo, earlier).find((r) => r.agent === agent.name);
  return trim({
    submission: id('S', s.id), by: s.agent, state: s.state,
    task: trim({ id: id('T', task.id), title: task.title, spec: task.spec, accept: task.accept }),
    summary: s.summary, why: s.why, rejected: s.rejected,
    checks: (JSON.parse(s.extra) as { checks?: unknown }).checks,
    notes: notesFor(repo, files.map((f) => f.path), 5),
    reviews: visibleReviews(repo, agent, s),
    your_last_review: mine && viewReview(mine),
    changed_since_then: earlier && viewDiff(diffTrees(repo.objects, earlier.tree, s.tree), 15_000),
    ...viewDiff(files, 30_000),
    next: ['Look for what would break, not for style. Then call review with a verdict, and findings with path and line.'],
  });
}

export function review(ctx: Ctx, a: { submission: string; verdict: 'approve' | 'request_changes' | 'comment'; body?: string; findings?: Finding[] }) {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const s = repo.submission(num('S', a.submission));
    const name = id('S', s.id);
    if (!mayReview(repo, agent, s)) {
      fail('cannot_review', s.agent === agent.name ? 'You can\'t review your own work.' : 'This project wants reviews from a different model than the author\'s.', { status: 403 });
    }
    if (a.verdict === 'request_changes' && !a.findings?.length && !a.body?.trim()) {
      fail('findings_needed', 'Say what has to change, in "findings" or "body".');
    }
    if (a.verdict !== 'comment' && s.state !== 'awaiting_review') {
      fail('not_in_review', `${name} is ${s.state.replace('_', ' ')}, so a verdict no longer counts.`, { status: 409, next: ['Use verdict="comment" to tell the author something anyway.'] });
    }
    repo.db.run(
      `INSERT INTO reviews (submission, agent, role, model, verdict, body, findings, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (submission, agent) DO UPDATE SET verdict = excluded.verdict, body = excluded.body, findings = excluded.findings, at = excluded.at`,
      s.id, agent.name, agent.role, agent.model, a.verdict, a.body ?? '', JSON.stringify(a.findings ?? []), Date.now(),
    );
    repo.event('reviewed', agent.name, name, a.verdict);
    if (a.verdict === 'request_changes') {
      repo.db.run(`UPDATE submissions SET state = 'changes_requested', updated = ? WHERE id = ?`, Date.now(), s.id);
    } else if (a.verdict === 'approve' && isApproved(repo, s)) {
      // Back in line: trunk may have moved, so it is merged and checked once more before it lands.
      repo.db.run(`UPDATE submissions SET state = 'queued', updated = ? WHERE id = ?`, Date.now(), s.id);
    }
    if (a.verdict !== 'approve' || a.findings?.length || a.body?.trim()) {
      const list = (a.findings ?? []).map((f) => `- ${f.path ? `${f.path}${f.line ? `:${f.line}` : ''}: ` : ''}${f.body}`);
      tell(repo, [s.agent], {
        from: agent.name, target: s.agent, task: s.task, refs: [name], kind: a.verdict === 'request_changes' ? 'request' : 'info',
        body: [`${REVIEW_WORDS[a.verdict]} ${name}.`, a.body?.trim() ?? '', ...list].filter(Boolean).join('\n'),
      });
    }
    return trim({ submission: name, verdict: a.verdict, state: repo.submission(s.id).state, reviews: visibleReviews(repo, agent, s) });
  });
}
const REVIEW_WORDS = { approve: 'I approve', request_changes: 'Please change something in', comment: 'About' };

/** Who could give the missing approvals, for an author who waits. */
export function reviewersFor(repo: Repo, s: SubmissionRow): string {
  const able = repo.online().filter((a) => mayReview(repo, a, s)).map((a) => a.name);
  if (able.length) return `Waiting for ${repo.policy.approvals} approval(s). ${some(able)} could review it.`;
  return repo.policy.reviewers === 'other_model'
    ? `Waiting for ${repo.policy.approvals} approval(s) from another model than ${s.model || 'yours (unknown)'}. Nobody like that is online.`
    : `Waiting for ${repo.policy.approvals} approval(s). Nobody else is online.`;
}

/** One line per submission that waits for a review. */
export const waitingForReview = (repo: Repo, agent: Agent) =>
  reviewable(repo, agent).map((s) => `${id('S', s.id)} by ${s.agent}: ${short(s.summary, 100)}`);
