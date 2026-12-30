import type { CheckRow, Checks } from './checks.ts';
import { viewCheck } from './checks.ts';
import { fail } from './errors.ts';
import { mergeTrees, type TreeMerge } from './merge.ts';
import { keptOut, mergeOptions, trunkNews } from './nearby.ts';
import { EMPTY_TREE } from './objects.ts';
import { demandPromises, keepPromises } from './promises.ts';
import { OPEN_STATES, type ChangeRow, type Repo, type SubmissionRow, type SubmissionState, type TaskRow, type WorkspaceRow } from './repo.ts';
import { isApproved, reviewersFor, viewReview, waitingForReview } from './reviews.ts';
import { tell, type Ctx } from './talk.ts';
import { addTasks, unmetNeeds, viewTask } from './tasks.ts';
import { id, num, some, trim } from './util.ts';
import { claimFor, ownWorkspace, requireSettled, store, sync, viewConflicts, workspaceFiles } from './work.ts';

const isOpen = (s: SubmissionRow) => ['queued', 'checking', 'awaiting_review'].includes(s.state);

/**
 * Brings work onto trunk, one submission after the other. Each is merged with everything before
 * it, checked in that merged state, and reviewed if the project wants that. Later submissions are
 * checked ahead of time, on the assumption that the ones before them will land.
 */
export class Landing {
  #repo: Repo;
  #checks: Checks;
  #busy = false;
  #again = false;
  /** Submissions whose author is on the line and gets the outcome as a reply, not as a message. */
  #awaited = new Set<number>();
  #merges = new Map<string, TreeMerge>();

  constructor(repo: Repo, checks: Checks) {
    this.#repo = repo;
    this.#checks = checks;
    repo.listen(() => this.pump());
    this.pump();
  }

  async land(ctx: Ctx, a: { workspace?: string; summary: string; why: string; rejected?: string; closes?: boolean; wait_s?: number }) {
    const { repo, agent } = ctx;
    const s = repo.db.tx(() => {
      const w = ownWorkspace(ctx, a.workspace);
      if (!a.summary.trim() || !a.why.trim()) fail('empty_summary', 'Say what changed in "summary" and the reason in "why". Others merge against it later.');
      requireSettled(repo, w);
      if (w.tree === w.base_tree) {
        fail('nothing_to_land', 'There are no changes to land.', {
          next: [`If ${id('T', w.task)} needs no change, call task_update with state="done" and say why in "note".`],
        });
      }
      this.#checkKeptOut(ctx, w);
      if (a.closes !== false) demandPromises(repo, w.id, w.tree);
      repo.db.run(`UPDATE submissions SET state = 'superseded', updated = ? WHERE workspace = ? AND state IN ${OPEN_STATES}`, Date.now(), w.id);
      // Landing the same thing again after a failure means: run the checks again.
      const last = repo.db.get<SubmissionRow>('SELECT * FROM submissions WHERE workspace = ? ORDER BY id DESC LIMIT 1', w.id);
      const failedOn = last?.state === 'checks_failed' && last.tree === w.tree ? (JSON.parse(last.extra) as { tested?: string }).tested : undefined;
      if (failedOn) this.#checks.retry(failedOn);
      return this.#submit(ctx, w, { kind: 'land', summary: a.summary.trim(), why: a.why.trim(), rejected: a.rejected?.trim() ?? '', closes: a.closes !== false });
    });
    repo.event('submitted', agent.name, id('S', s), a.summary.trim());
    return this.#outcome(ctx, s, a.wait_s ?? 50);
  }

  /** Takes a landed change back out, keeping everything that landed after it. */
  async revert(ctx: Ctx, a: { change: string; why: string; wait_s?: number }) {
    const { repo, agent } = ctx;
    const s = repo.db.tx(() => {
      const c = repo.change(num('C', a.change));
      const name = id('C', c.id);
      if (!a.why.trim()) fail('empty_summary', 'Say in "why" what is wrong with the change.');
      if (c.parent === null) fail('bad_revert', `${name} is the beginning of the project.`);
      const head = repo.head();
      const m = mergeTrees(repo.objects, c.tree, repo.change(c.parent).tree, head.tree);
      if (m.conflicts.length) {
        const later = [...new Set(m.conflicts.flatMap((x) => repo.landedOn(x.path, c.id)))].map((x) => id('C', x.id));
        fail('revert_conflict', `Later changes touch the same lines as ${name}, so it can't be taken out automatically.`, {
          status: 409, data: { files: m.conflicts.map((x) => x.path), later_changes: [...new Set(later)] },
          next: [`See it with diff ref="${name}", then fix it by hand in a task of its own.`],
        });
      }
      if (m.tree === head.tree) fail('nothing_to_land', `Nothing of ${name} is left on trunk.`);
      const task = addTasks(ctx, [{ title: `Revert ${name}: ${c.summary}`, spec: a.why.trim() }])[0]!.task;
      const w = { ...claimFor(repo, agent.name, task), tree: m.tree };
      store(repo, w, `revert ${name}`);
      this.#checkKeptOut(ctx, w);
      return this.#submit(ctx, w, { kind: 'revert', summary: `Revert ${name}: ${c.summary}`, why: a.why.trim(), rejected: '', closes: true, extra: { reverts: name } });
    });
    repo.event('submitted', agent.name, id('S', s), `Revert ${a.change}`);
    return this.#outcome(ctx, s, a.wait_s ?? 50);
  }

  #checkKeptOut(ctx: Ctx, w: WorkspaceRow) {
    const { repo, agent } = ctx;
    const shut = keptOut(repo, agent.name, workspaceFiles(repo, w.id));
    if (!shut.length) return;
    const by = shut[0]!;
    fail('area_taken', `${by.agent} has ${by.pattern} to themselves for now: ${by.text}`, {
      status: 409, next: [`Your work is saved. Ask ${by.agent} with say, or land after they do.`],
    });
  }

  #submit(ctx: Ctx, w: WorkspaceRow, s: { kind: SubmissionRow['kind']; summary: string; why: string; rejected: string; closes: boolean; extra?: object }): number {
    const now = Date.now();
    return this.#repo.db.run(
      `INSERT INTO submissions (workspace, agent, model, task, kind, base_change, base_tree, tree, summary, why, rejected, closes, state, detail, extra, at, updated)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'queued', '{}', ?, ?, ?)`,
      w.id, ctx.agent.name, ctx.agent.model, w.task, s.kind, w.base_change, w.base_tree, w.tree, s.summary, s.why, s.rejected,
      s.closes ? 1 : 0, JSON.stringify(s.extra ?? {}), now, now,
    ).id;
  }

  /** Waits for a submission to be decided and says what the author should do next. */
  async #outcome(ctx: Ctx, n: number, seconds: number) {
    const { repo } = ctx;
    this.#awaited.add(n);
    const s = await repo.until(() => {
      const now = repo.submission(n);
      return isOpen(now) && now.state !== 'awaiting_review' ? undefined : now;
    }, seconds, ctx.signal).finally(() => this.#awaited.delete(n)) ?? repo.submission(n);
    const name = id('S', n);
    const detail = JSON.parse(s.detail) as Record<string, unknown>;
    if (s.state === 'landed') return trim({ landed: id('C', s.change!), submission: name, ...detail });
    if (s.state === 'awaiting_review') {
      const others = waitingForReview(repo, ctx.agent);
      return trim({
        submission: name, state: s.state, message: reviewersFor(repo, s), can_review: others,
        next: [...(others.length ? ['Return the favour: call review_next.'] : []), 'You can start the next task now. A message tells you how this went.'],
      });
    }
    if (isOpen(s)) {
      return trim({
        submission: name, state: s.state, message: 'Still running. You don\'t have to wait.',
        next: ['Call start to take the next task. A message tells you how this went.', 'Or call inbox with wait_s=50 to wait.'],
      });
    }
    // The author is here, so the merge goes straight into their directory.
    if (s.state === 'conflict' && s.kind === 'land') return { submission: name, state: s.state, ...sync(ctx, { workspace: id('W', s.workspace) }) };
    return trim({ submission: name, state: s.state, ...detail });
  }

  // --- The queue ---

  /** Moves the queue as far as it goes. Called after everything that happens. */
  pump() {
    if (this.#busy) {
      this.#again = true;
      return;
    }
    this.#busy = true;
    try {
      do {
        this.#again = false;
        this.#step();
      } while (this.#again);
    } finally {
      this.#busy = false;
    }
  }

  #step() {
    const repo = this.#repo;
    const queue = repo.db.all<SubmissionRow>(`SELECT * FROM submissions WHERE state IN ('queued', 'checking') ORDER BY id`);
    const wanted = new Set<string>();
    if (queue.length) {
      const limit = repo.policy.parallel_checks;
      // The snapshot the next submission goes on top of, and whether that is trunk itself.
      let base = repo.head().tree;
      let certain = true;
      for (const s of queue) {
        const trunk = repo.head().tree;
        const approved = isApproved(repo, s);
        // Work that still needs a review may take long, so nothing is built on it.
        const onto = approved ? base : trunk;
        const sure = certain || !approved;
        const m = this.#merge(s, onto);
        if (m.conflicts.length || m.tree === onto) {
          if (sure) this.#fail(s, m.conflicts.length ? 'conflict' : 'empty', m);
          continue;
        }
        const checks = this.#checks.state(m.tree);
        if (checks.failed) {
          if (sure && !this.#awaitBaseline(checks.failed, trunk, wanted)) this.#fail(s, 'checks_failed', m, checks.failed);
          continue;
        }
        if (!checks.passed) {
          if (wanted.size >= limit) break;
          wanted.add(m.tree);
          if (s.state !== 'checking') this.#set(s, 'checking');
        } else if (!approved) {
          this.#keep(s, { checks: checks.results.map((c) => viewCheck(c)) });
          this.#set(s, 'awaiting_review');
          continue;
        } else if (sure) {
          this.#land(s, m, checks.results);
          base = repo.head().tree;
          continue;
        }
        if (approved) {
          base = m.tree;
          certain = false;
        }
      }
    }
    for (const tree of this.#checks.running) if (!wanted.has(tree)) this.#checks.cancel(tree);
    for (const tree of wanted) void this.#checks.run(tree);
  }

  /** Before blaming the author, finds out whether trunk fails too. True while that is running. */
  #awaitBaseline(failed: CheckRow, trunk: string, wanted: Set<string>): boolean {
    if (trunk === EMPTY_TREE || this.#checks.result(trunk, { name: failed.name, run: failed.run, timeout_s: 0 })) return false;
    const known = this.#checks.state(trunk);
    if (known.passed || known.failed) return false;
    wanted.add(trunk);
    return true;
  }

  #merge(s: SubmissionRow, onto: string): TreeMerge {
    const key = `${s.id} ${onto}`;
    let m = this.#merges.get(key);
    if (!m) {
      if (this.#merges.size > 200) this.#merges.clear();
      m = mergeTrees(this.#repo.objects, s.base_tree, s.tree, onto, mergeOptions(this.#repo, s));
      this.#merges.set(key, m);
    }
    return m;
  }

  #set(s: SubmissionRow, state: SubmissionState, detail?: object) {
    this.#repo.db.run('UPDATE submissions SET state = ?, detail = ?, updated = ? WHERE id = ?', state, detail ? JSON.stringify(detail) : s.detail, Date.now(), s.id);
    this.#repo.event(state, s.agent, id('S', s.id), s.summary);
  }

  #keep(s: SubmissionRow, extra: object) {
    const merged = { ...(JSON.parse(s.extra) as object), ...extra };
    this.#repo.db.run('UPDATE submissions SET extra = ? WHERE id = ?', JSON.stringify(merged), s.id);
  }

  // --- How it ends ---

  #fail(s: SubmissionRow, state: 'conflict' | 'empty' | 'checks_failed', m: TreeMerge, failed?: CheckRow) {
    const repo = this.#repo;
    const news = repo.db.all<ChangeRow>('SELECT * FROM changes WHERE id > ? ORDER BY id DESC', s.base_change);
    const mixed = m.tree !== s.tree;
    const task = id('T', s.task);
    let detail: Record<string, unknown>;
    if (state === 'conflict') {
      detail = { message: 'Your work and trunk change the same lines.', conflicts: viewConflicts(repo, m.conflicts, s.base_change, 'your_line') };
    } else if (state === 'empty') {
      detail = { message: 'Trunk already contains all of this, so there is nothing to land.', next: [`If ${task} is finished, call task_update with state="done".`] };
    } else {
      const onTrunk = this.#checks.result(repo.head().tree, { name: failed!.name, run: failed!.run, timeout_s: 0 });
      detail = trim({
        message: `The check "${failed!.name}" failed${mixed ? ' with your work merged into trunk' : ''}. ${failed!.detail}`.trim(),
        check: { ...viewCheck(failed!, 6000), run: failed!.run },
        on_trunk: onTrunk ? (onTrunk.ok ? 'It passes on trunk without your work.' : 'It fails on trunk too, so your work may not be the cause.') : undefined,
        merged_with: mixed ? news.slice(0, 10).map((c) => `${id('C', c.id)} by ${c.agent}: ${c.summary}`) : undefined,
        next: [
          mixed ? 'Call sync to get those changes, then run the check in your directory.' : 'Run the check in your directory and fix it.',
          'Then land again. Landing without a change runs the check once more.',
        ],
      });
      this.#keep(s, { tested: m.tree });
    }
    repo.db.tx(() => {
      this.#set(s, state, detail);
      if (s.kind === 'revert') {
        // Nobody is working on this, so it shouldn't stay behind as work in progress.
        repo.db.run(`UPDATE workspaces SET state = 'discarded' WHERE id = ?`, s.workspace);
        repo.db.run(`UPDATE tasks SET state = 'cancelled', assignee = NULL WHERE id = ?`, s.task);
      }
      if (!this.#awaited.has(s.id)) {
        const files = state === 'conflict' ? ` in ${some(m.conflicts.map((c) => c.path))}` : '';
        tell(repo, [s.agent], {
          kind: 'blocker', task: s.task, refs: [id('S', s.id)],
          body: `${id('S', s.id)} (${s.summary}) did not land. ${String(detail.message)}${files}\n`
            + (s.kind === 'revert' ? `Details: show ref=${id('S', s.id)}.` : `Call start with task="${task}" to go back to it${state === 'conflict' ? ', then sync' : ''}. Details: show ref=${id('S', s.id)}.`),
        });
      }
    });
  }

  #land(s: SubmissionRow, m: TreeMerge, checks: CheckRow[]) {
    const repo = this.#repo;
    repo.db.tx(() => {
      const extra = JSON.parse(s.extra) as { reverts?: string };
      const reviews = repo.db.all<Parameters<typeof viewReview>[0]>(`SELECT * FROM reviews WHERE submission = ? AND verdict <> 'pending'`, s.id);
      const change = repo.addChange({
        kind: s.kind, tree: m.tree, agent: { name: s.agent, role: 'agent', model: s.model }, summary: s.summary, why: s.why, rejected: s.rejected,
        task: s.task, submission: s.id, extra,
        evidence: trim({
          checks: checks.map((c) => viewCheck(c)), reviews: reviews.map((r) => ({ by: r.agent, model: r.model, verdict: r.verdict })),
          merged: m.merged, kept_both: m.keptBoth.map((k) => `${k.path}:${k.line}`),
        }),
      });
      const name = id('C', change.id);
      keepPromises(repo, s.workspace, m.tree, change.id);
      const left = this.#moveWorkspace(s, m, change);
      const closed = !!s.closes && !left && this.#closeTask(s, name);
      if (extra.reverts) this.#reopen(extra.reverts, name, s);
      const unblocked = closed
        ? repo.db.all<TaskRow>(`SELECT t.* FROM task_needs n JOIN tasks t ON t.id = n.task WHERE n.needs = ? AND t.state = 'open'`, s.task).filter((t) => !unmetNeeds(repo, t.id).length)
        : [];
      this.#warn(change);
      this.#set(s, 'landed', trim({
        tree: repo.workspace(s.workspace).tree, workspace: id('W', s.workspace),
        checks: checks.map((c) => viewCheck(c)),
        also_merged: m.merged, kept_both: m.keptBoth.map((k) => `${k.path}:${k.line}`),
        task: closed ? `${id('T', s.task)} is done.` : `${id('T', s.task)} stays open.`,
        left_over: left ? 'You edited more after landing. Those edits are saved in the same workspace. Land again to add them.' : undefined,
        unblocked: unblocked.map((t) => `${id('T', t.id)} ${t.title}`),
        next: [closed ? 'Call start for the next task.' : 'Keep going in the same directory, then land again.'],
      }));
      repo.db.run('UPDATE submissions SET change = ? WHERE id = ?', change.id, s.id);
      if (!this.#awaited.has(s.id)) tell(repo, [s.agent], { task: s.task, refs: [name], body: `${id('S', s.id)} landed as ${name}: ${s.summary}` });
    });
  }

  /** Puts the workspace on top of what landed. True if it holds edits made after submitting. */
  #moveWorkspace(s: SubmissionRow, m: TreeMerge, change: ChangeRow): boolean {
    const repo = this.#repo;
    const w = repo.workspace(s.workspace);
    if (w.state !== 'active') return false;
    const later = w.tree !== s.tree ? mergeTrees(repo.objects, s.tree, w.tree, m.tree, mergeOptions(repo, w)) : undefined;
    const conflicts = later?.conflicts.map((c) => ({ path: c.path, type: c.type, marked: !!c.regions, hash: repo.objects.file(later.tree, c.path)?.hash ?? '' })) ?? [];
    store(repo, { ...w, base_change: change.id, base_tree: m.tree, tree: later?.tree ?? m.tree, conflicts: JSON.stringify(conflicts) }, `landed ${id('C', change.id)}`);
    const left = !!later && later.tree !== m.tree;
    if (s.closes && !left) repo.db.run(`UPDATE workspaces SET state = 'landed' WHERE id = ?`, w.id);
    return left;
  }

  #closeTask(s: SubmissionRow, change: string): boolean {
    const repo = this.#repo;
    const t = repo.task(s.task);
    repo.db.run(`UPDATE tasks SET state = 'done', result = ?, updated = ? WHERE id = ?`, `${change}: ${s.summary}`, Date.now(), t.id);
    repo.event('task_done', s.agent, id('T', t.id), t.title);
    const creator = repo.db.get<{ role: string }>('SELECT role FROM presence WHERE agent = ?', t.created_by);
    if (creator?.role === 'agent' && t.created_by !== s.agent) {
      tell(repo, [t.created_by], { from: s.agent, target: t.created_by, task: t.id, refs: [change], body: `${id('T', t.id)} "${t.title}" is done and on trunk as ${change}: ${s.summary}` });
    }
    return true;
  }

  /** The work of a reverted change is no longer on trunk, so its task isn't done. */
  #reopen(reverted: string, by: string, s: SubmissionRow) {
    const repo = this.#repo;
    const c = repo.change(num('C', reverted));
    if (!c.task || repo.task(c.task).state !== 'done') return;
    repo.db.run(`UPDATE tasks SET state = 'open', assignee = NULL, updated = ? WHERE id = ?`, Date.now(), c.task);
    tell(repo, c.agent === s.agent ? [] : [c.agent], {
      from: s.agent, target: id('T', c.task), task: c.task, refs: [by, reverted], kind: 'info',
      body: `${reverted} was reverted in ${by}, so ${id('T', c.task)} is open again. ${s.why}`,
    });
    repo.event('task_reopened', s.agent, id('T', c.task), s.why);
  }

  /** Tells agents whose unlanded edits now collide with trunk, while their memory is fresh. */
  #warn(change: ChangeRow) {
    const repo = this.#repo;
    const paths = new Set(repo.changedPaths(change.id));
    for (const w of repo.db.all<WorkspaceRow>(`SELECT * FROM workspaces WHERE state = 'active' AND agent <> ?`, change.agent)) {
      if (!workspaceFiles(repo, w.id).some((p) => paths.has(p))) continue;
      const hit = trunkNews(repo, w)?.will_conflict;
      if (!hit?.length) continue;
      tell(repo, [w.agent], {
        task: w.task, refs: [id('C', change.id)],
        body: `${id('C', change.id)} by ${change.agent} landed (${change.summary}) and changes the same lines as you: ${some(hit)}. Call sync to merge it now.`,
      });
    }
  }
}

/** One submission in full. */
export function describeSubmission(repo: Repo, s: SubmissionRow) {
  return trim({
    submission: id('S', s.id), by: s.agent, model: s.model, task: `${id('T', s.task)} ${repo.task(s.task).title}`, workspace: id('W', s.workspace),
    state: s.state, summary: s.summary, why: s.why, rejected: s.rejected, change: s.change && id('C', s.change), ...(JSON.parse(s.detail) as object),
  });
}

/** What is in line to land, and where each one stands. */
export function viewQueue(repo: Repo) {
  return repo.db.all<SubmissionRow>(`SELECT * FROM submissions WHERE state IN ${OPEN_STATES} ORDER BY id`)
    .map((s) => trim({ submission: id('S', s.id), by: s.agent, state: s.state, task: viewTask(repo, repo.task(s.task)).id, summary: s.summary }));
}
