import { fail } from './errors.ts';
import { hasMarkers, mergeTrees, type Conflict, type TreeMerge } from './merge.ts';
import { notesFor, recentChanges, viewChange } from './history.ts';
import { mergeOptions, nearby, radar, setPlan, trunkNews, warnBoth } from './nearby.ts';
import { isHash, type Edit, type FileKind } from './objects.ts';
import { checkPath, cleanPattern } from './paths.ts';
import { promisesFor } from './promises.ts';
import { OPEN_STATES, type Repo, type SubmissionRow, type TaskRow, type WorkspaceRow } from './repo.ts';
import { tell, type Ctx } from './talk.ts';
import { addTasks, closeWork, describeTask, needsOf, unmetNeeds, viewTask } from './tasks.ts';
import { ago, id, num, some, trim } from './util.ts';

/** A conflict the workspace still has to settle. `hash` is what the sync wrote there. */
type OpenConflict = { path: string; type: Conflict['type']; marked: boolean; hash: string };

// --- Claiming ---

/** Agents that went silent lose their task. Their saved work goes to whoever takes it next. */
export function sweep(repo: Repo) {
  const gone = repo.db.all<WorkspaceRow & { seen: number }>(
    `SELECT w.*, p.seen FROM workspaces w JOIN presence p ON p.agent = w.agent
     WHERE w.state = 'active' AND p.seen < ? AND NOT EXISTS (
       SELECT 1 FROM submissions s WHERE s.workspace = w.id AND s.state IN ${OPEN_STATES})`, repo.aliveSince(),
  );
  for (const w of gone) {
    repo.db.tx(() => {
      repo.db.run(`UPDATE workspaces SET state = 'orphaned' WHERE id = ?`, w.id);
      repo.db.run(`UPDATE tasks SET state = 'open', assignee = NULL, updated = ? WHERE id = ? AND state = 'claimed'`, Date.now(), w.task);
      repo.event('orphaned', w.agent, id('T', w.task), `silent for ${ago(w.seen)}, so the task is free again`);
    });
  }
}

const activeWorkspace = (repo: Repo, agent: string) => repo.db.get<WorkspaceRow>(
  `SELECT * FROM workspaces w WHERE agent = ? AND state = 'active' AND NOT EXISTS (
     SELECT 1 FROM submissions s WHERE s.workspace = w.id AND s.state IN ${OPEN_STATES})
   ORDER BY updated DESC, id DESC LIMIT 1`, agent,
);

/** The best task to do now: urgent first, then where the fewest others are working. */
function pickTask(repo: Repo, agent: string): TaskRow | undefined {
  const ready = repo.db.all<TaskRow>(
    `SELECT * FROM tasks t WHERE state = 'open'
     AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks d ON d.id = n.needs WHERE n.task = t.id AND d.state <> 'done')
     AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.task = t.id AND w.agent = ? AND w.state IN ('dropped', 'discarded'))
     ORDER BY priority DESC, id`, agent,
  );
  const scored = ready.map((task) => {
    const near = nearby(repo, agent, JSON.parse(task.paths) as string[]);
    return { task, crowd: near.length, shut: near.some((n) => n.exclusive) };
  });
  return scored
    .filter((s) => !s.shut)
    .sort((a, b) => b.task.priority - a.task.priority || a.crowd - b.crowd || a.task.id - b.task.id)[0]?.task;
}

export function claimFor(repo: Repo, agent: string, task: TaskRow): WorkspaceRow {
  const name = id('T', task.id);
  if (task.state === 'done' || task.state === 'cancelled') {
    fail('task_closed', `${name} is ${task.state}.`, { next: ['Call start with no task to get the next one.'] });
  }
  const last = repo.db.get<WorkspaceRow>('SELECT * FROM workspaces WHERE task = ? ORDER BY id DESC LIMIT 1', task.id);
  if (task.state === 'claimed') {
    if (last?.state === 'active' && last.agent === agent) return last;
    const seen = repo.db.get<{ seen: number }>('SELECT seen FROM presence WHERE agent = ?', task.assignee!)?.seen;
    fail('task_taken', `${task.assignee} is on ${name}${seen ? `, last heard from ${ago(seen)} ago` : ''}.`, {
      status: 409,
      next: ['Call start with no task to get another one.', `Offer help: say with to="${name}".`],
    });
  }
  const unmet = unmetNeeds(repo, task.id);
  if (unmet.length) {
    fail('task_waiting', `${name} waits for ${some(unmet.map((t) => `${id('T', t.id)} (${t.state})`))}.`, {
      status: 409,
      next: ['Call start with no task to get one that is ready.', `If it doesn't really need them, change "needs" with task_update.`],
    });
  }
  // Pick up where the last agent stopped, on the version they started from, so a sync can merge it.
  const inherit = last && ['orphaned', 'dropped'].includes(last.state) && last.tree !== last.base_tree ? last : undefined;
  const head = repo.head();
  const now = Date.now();
  const n = repo.db.run(
    `INSERT INTO workspaces (agent, task, state, base_change, base_tree, tree, note, conflicts, at, updated)
     VALUES (?, ?, 'active', ?, ?, ?, ?, ?, ?, ?)`,
    agent, task.id, inherit?.base_change ?? head.id, inherit?.base_tree ?? head.tree, inherit?.tree ?? head.tree,
    inherit?.note ?? '', inherit?.conflicts ?? '[]', now, now,
  ).id;
  repo.db.run(`UPDATE tasks SET state = 'claimed', assignee = ?, updated = ? WHERE id = ?`, agent, now, task.id);
  setPlan(repo, repo.workspace(n), JSON.parse(task.paths) as string[], task.title);
  store(repo, repo.workspace(n), 'start');
  repo.event('claimed', agent, name, task.title);
  return repo.workspace(n);
}

export async function start(ctx: Ctx, a: { task?: string; title?: string; spec?: string; paths?: string[]; wait_s?: number }) {
  const { repo, agent } = ctx;
  sweep(repo);
  let resumed = false;
  const choose = (): WorkspaceRow | undefined => {
    if (a.title) return claimFor(repo, agent.name, addTasks(ctx, [{ title: a.title, spec: a.spec, paths: a.paths }])[0]!.task);
    if (a.task) return claimFor(repo, agent.name, repo.task(num('T', a.task)));
    const current = activeWorkspace(repo, agent.name);
    if (current) return current;
    const next = pickTask(repo, agent.name);
    return next && claimFor(repo, agent.name, next);
  };
  const take = () => repo.db.tx(() => {
    const newest = repo.db.get<{ id: number | null }>('SELECT max(id) AS id FROM workspaces')!.id ?? 0;
    const w = choose();
    resumed = !!w && w.id <= newest;
    return w;
  });
  const w = a.task || a.title ? take()! : await repo.until(take, a.wait_s ?? 0, ctx.signal);
  if (!w) return nothingReady(repo);
  return describeWork(repo, w, resumed);
}

function nothingReady(repo: Repo) {
  const busy = repo.db.all<TaskRow>(`SELECT * FROM tasks WHERE state = 'claimed' ORDER BY id`);
  const waiting = repo.db.all<TaskRow>(`SELECT * FROM tasks WHERE state = 'open' ORDER BY id`);
  return trim({
    workspace: null, message: 'No task is ready for you.',
    in_progress: busy.map((t) => `${id('T', t.id)} ${t.title} (${t.assignee})`),
    waiting: waiting.map((t) => viewTask(repo, t)),
    next: [
      ...(busy.length || waiting.length ? ['Call start with wait_s=50 to wait for one.'] : ['Everything is done. Stop, unless you know of more work.']),
      'Check review_next: others may need a review.',
      'If you see something worth doing, call start with a title.',
    ],
  });
}

/** What an agent needs to begin, or to carry on after losing its context. */
function describeWork(repo: Repo, w: WorkspaceRow, resumed: boolean) {
  const task = repo.task(w.task);
  const edited = workspaceFiles(repo, w.id);
  const patterns = [...(JSON.parse(task.paths) as string[]), ...edited];
  const previous = repo.db.get<WorkspaceRow>('SELECT * FROM workspaces WHERE task = ? AND id < ? ORDER BY id DESC LIMIT 1', w.task, w.id);
  const inherited = !resumed && edited.length > 0 && previous;
  const last = repo.db.get<SubmissionRow>('SELECT * FROM submissions WHERE workspace = ? ORDER BY id DESC LIMIT 1', w.id);
  const conflicts = openConflicts(repo, w);
  const near = nearby(repo, w.agent, patterns);
  const others = repo.db.all<{ agent: string }>(
    `SELECT DISTINCT w.agent FROM workspaces w JOIN presence p ON p.agent = w.agent WHERE w.state = 'active' AND w.agent <> ? AND p.seen > ?`,
    w.agent, repo.aliveSince(),
  );
  return trim({
    workspace: id('W', w.id), tree: w.tree, resumed: resumed || undefined,
    task: describeTask(repo, task),
    handoff: inherited
      ? { from: previous.agent, note: w.note || '(they left no note)', files: edited, tip: 'Their work is in your directory. See it with diff.' }
      : undefined,
    your_note: resumed ? w.note : undefined,
    your_files: resumed ? edited : undefined,
    last_landing: resumed && last ? { submission: id('S', last.id), state: last.state, ...(JSON.parse(last.detail) as object) } : undefined,
    unresolved: conflicts.map((c) => c.path),
    notes: notesFor(repo, patterns),
    promises: promisesFor(repo, w.agent, patterns, needsOf(repo, task.id).map((t) => t.id)),
    recent_changes: recentChanges(repo, patterns, 4),
    nearby: near,
    next: near.length || others.length
      ? [`${some((near.length ? near : others).map((n) => n.agent))} ${near.length > 1 || (!near.length && others.length > 1) ? 'are' : 'is'} working ${near.length ? 'in the same area' : 'too'}. Before you edit, call plan with the files and functions you will change.`]
      : undefined,
  });
}

// --- Planning ---

/** Says what will change, before it does. Agents working in the same place hear of it. */
export function plan(ctx: Ctx, a: { workspace?: string; paths: string[]; text: string; exclusive?: boolean }) {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    const patterns = a.paths.map(cleanPattern);
    const near = nearby(repo, agent.name, patterns);
    const names = [...new Set(near.map((n) => n.agent))];
    if (near.some((n) => n.exclusive) || (a.exclusive && near.length)) {
      const owner = near.find((n) => n.exclusive)?.agent;
      fail('area_taken', owner ? `${owner} has this area to themselves for now.` : `${some(names)} already ${names.length > 1 ? 'work' : 'works'} there, so you can't have it to yourself.`, {
        status: 409, data: { nearby: near },
        next: [`Ask them: say with to="${owner ?? names[0]}", kind="question" and wait_s=50.`, ...(owner ? ['Or plan around their files.'] : ['Or plan without exclusive. Merging handles most overlaps.'])],
      });
    }
    setPlan(repo, w, patterns, a.text, a.exclusive);
    if (near.length) {
      tell(repo, names, {
        from: agent.name, target: names.join(', '), refs: [id('W', w.id)],
        body: `My plan for ${id('T', w.task)} "${repo.task(w.task).title}": ${a.text} (${some(patterns, 8)})`,
      });
    }
    repo.event('plan', agent.name, id('W', w.id), `${a.text} (${some(patterns)})`);
    return trim({
      planned: patterns, exclusive: a.exclusive || undefined, nearby: near,
      next: near.length ? [`${some(names)} heard your plan. If your changes collide with theirs, agree on who does what before you edit: say.`] : undefined,
    });
  });
}

// --- Saving ---

export function workspaceFiles(repo: Repo, w: number): string[] {
  return repo.db.all<{ path: string }>('SELECT path FROM workspace_paths WHERE workspace = ? ORDER BY path', w).map((r) => r.path);
}

/** Writes a workspace's new state and a checkpoint to come back to. */
export function store(repo: Repo, w: WorkspaceRow, note: string): number {
  const now = Date.now();
  const checkpoint = repo.db.run(
    'INSERT INTO checkpoints (workspace, parent, base_change, base_tree, tree, conflicts, note, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
    w.id, w.checkpoint, w.base_change, w.base_tree, w.tree, w.conflicts, note, now,
  ).id;
  restore(repo, { ...w, checkpoint });
  return checkpoint;
}

function restore(repo: Repo, w: WorkspaceRow) {
  repo.db.run(
    'UPDATE workspaces SET base_change = ?, base_tree = ?, tree = ?, conflicts = ?, note = ?, checkpoint = ?, updated = ? WHERE id = ?',
    w.base_change, w.base_tree, w.tree, w.conflicts, w.note, w.checkpoint, Date.now(), w.id,
  );
  repo.db.run('DELETE FROM workspace_paths WHERE workspace = ?', w.id);
  for (const d of repo.objects.diff(w.base_tree, w.tree)) repo.db.run('INSERT INTO workspace_paths VALUES (?, ?)', w.id, d.path);
}

/** The caller's workspace. One that timed out comes back to life if nobody took the task. */
export function ownWorkspace(ctx: Ctx, ref?: string): WorkspaceRow {
  const { repo, agent } = ctx;
  let w: WorkspaceRow | undefined;
  if (ref) w = repo.workspace(num('W', ref));
  else w = activeWorkspace(repo, agent.name)
    ?? repo.db.get<WorkspaceRow>(`SELECT * FROM workspaces WHERE agent = ? AND state = 'active' ORDER BY updated DESC LIMIT 1`, agent.name);
  if (!w) fail('no_workspace', 'You have no work in progress.', { next: ['Call start.'] });
  if (w.agent !== agent.name) fail('not_yours', `${id('W', w.id)} belongs to ${w.agent}.`, { status: 403 });
  if (w.state === 'active') return w;
  const task = repo.task(w.task);
  if (w.state === 'orphaned' && task.state === 'open') {
    repo.db.run(`UPDATE workspaces SET state = 'active' WHERE id = ?`, w.id);
    repo.db.run(`UPDATE tasks SET state = 'claimed', assignee = ? WHERE id = ?`, agent.name, task.id);
    repo.event('claimed', agent.name, id('T', task.id), 'back again');
    return repo.workspace(w.id);
  }
  const why = w.state === 'orphaned'
    ? `You were silent too long, and ${task.assignee ?? 'someone'} took over ${id('T', task.id)}, starting from your last save.`
    : `${id('W', w.id)} is ${w.state}.`;
  fail('workspace_closed', why, { status: 409, data: { state: w.state }, next: ['Call start for something new.'] });
}

function openConflicts(repo: Repo, w: WorkspaceRow, settled: string[] = []): OpenConflict[] {
  return (JSON.parse(w.conflicts) as OpenConflict[]).filter((c) => {
    const file = repo.objects.file(w.tree, c.path);
    if (!file) return false;
    if (c.marked) return hasMarkers(repo.objects.blob(file.hash).toString('latin1'));
    return file.hash === c.hash && !settled.includes(c.path);
  });
}

/** Refuses to go on while conflicts from the last sync are open. */
export function requireSettled(repo: Repo, w: WorkspaceRow) {
  const open = openConflicts(repo, w);
  if (!open.length) return;
  fail('unresolved_conflicts', `Settle ${some(open.map((c) => c.path))} from the last sync first.`, {
    status: 409, next: ['Edit out the conflict markers. For a file without markers, save with resolved=["path"].'],
  });
}

const KINDS = new Set<FileKind>(['f', 'x', 'l']);

function readEdits(repo: Repo, edits: Record<string, [FileKind, string] | null>, limited = true): Edit[] {
  const limit = limited ? repo.policy.max_file_mb * 1024 * 1024 : Infinity;
  return Object.entries(edits).map(([path, file]) => {
    checkPath(path);
    if (file === null) return { path, file };
    const [kind, hash] = Array.isArray(file) ? file : [];
    if (!KINDS.has(kind!) || !isHash(hash)) fail('bad_edit', `The entry for ${path} is malformed.`);
    if (!repo.objects.hasBlob(hash)) fail('missing_object', `The content of ${path} was not uploaded.`);
    if (repo.objects.blobSize(hash) > limit) {
      fail('file_too_large', `${path} is over the ${repo.policy.max_file_mb} MB limit.`, { next: ['Add it to .knujiaignore, or delete it.'] });
    }
    return { path, file: { kind: kind!, hash } };
  });
}

export function applyEdits(repo: Repo, tree: string, edits: Record<string, [FileKind, string] | null>): string {
  const applied = repo.objects.apply(tree, readEdits(repo, edits));
  if (applied.collisions.length) {
    fail('path_clash', `${some(applied.collisions)}: the name clashes with another file or folder.`, {
      next: ['Names that differ only by upper and lower case count as the same. Rename one.'],
    });
  }
  return applied.tree;
}

export function save(ctx: Ctx, a: {
  workspace: string; parent: string; edits: Record<string, [FileKind, string] | null>; note?: string; resolved?: string[]; auto?: boolean;
}) {
  const { repo } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    if (w.tree !== a.parent) {
      fail('stale_directory', 'This directory is not at the last saved state of the workspace. Another directory may be using it.', {
        status: 409, next: ['Call start to refresh the directory. Files with unsaved edits are backed up first.'],
      });
    }
    const tree = applyEdits(repo, w.tree, a.edits);
    const left = openConflicts(repo, { ...w, tree }, a.resolved);
    const next = { ...w, tree, note: a.note ?? w.note, conflicts: JSON.stringify(left) };
    const changed = tree !== w.tree;
    const checkpoint = changed || a.note || next.conflicts !== w.conflicts ? store(repo, next, a.note ?? '') : w.checkpoint;
    const now = repo.workspace(w.id);
    const near = radar(repo, now);
    const trunk = trunkNews(repo, now);
    warnBoth(repo, now, near, trunk, !!a.auto);
    if (changed) repo.event('saved', w.agent, id('W', w.id), a.note ?? '');
    return trim({
      workspace: id('W', w.id), checkpoint: checkpoint ? id('K', checkpoint) : undefined, tree,
      files_changed: workspaceFiles(repo, w.id).length,
      unresolved: left.map((c) => (c.marked ? `${c.path}: conflict markers are still in it` : `${c.path}: decide, then save with resolved=["${c.path}"]`)),
      others_in_your_files: near, trunk,
    });
  });
}

// --- Syncing ---

export function viewConflicts(repo: Repo, conflicts: Conflict[], base: number, where: 'line' | 'your_line') {
  return conflicts.map((c) => trim({
    path: c.path, type: c.type, what_to_do: c.detail,
    regions: c.regions?.slice(0, 20).map((r) => ({ line: r[where], before: r.base, yours: r.yours, trunk: r.trunk })),
    // The other side's reasons are what makes a good resolution possible.
    trunk_side: repo.landedOn(c.path.replace(/\.yours(?=\/|$)/, ''), base).slice(0, 3).map(viewChange),
  }));
}

function adopt(repo: Repo, w: WorkspaceRow, m: TreeMerge, onto: { base_change: number; base_tree: string }, note: string) {
  store(repo, { ...w, ...onto, tree: m.tree, conflicts: allConflicts(repo, w, m) }, note);
}

/** The conflicts of a merge, and those from before that nobody has settled yet. */
export function allConflicts(repo: Repo, w: WorkspaceRow, m: TreeMerge): string {
  const added: OpenConflict[] = m.conflicts.map((c) => ({
    path: c.path, type: c.type, marked: !!c.regions, hash: repo.objects.file(m.tree, c.path)?.hash ?? '',
  }));
  const before = openConflicts(repo, { ...w, tree: m.tree }).filter((c) => !added.some((a) => a.path === c.path));
  return JSON.stringify([...before, ...added]);
}

export function sync(ctx: Ctx, a: { workspace: string }) {
  const { repo } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    requireSettled(repo, w);
    const head = repo.head();
    if (w.base_tree === head.tree) {
      if (w.base_change !== head.id) repo.db.run('UPDATE workspaces SET base_change = ? WHERE id = ?', head.id, w.id);
      return { tree: w.tree, up_to_date: true };
    }
    const m = mergeTrees(repo.objects, w.base_tree, w.tree, head.tree, mergeOptions(repo, w));
    const news = repo.db.all<{ id: number; agent: string; summary: string }>('SELECT id, agent, summary FROM changes WHERE id > ? ORDER BY id DESC LIMIT 15', w.base_change);
    const conflicts = viewConflicts(repo, m.conflicts, w.base_change, 'line');
    adopt(repo, w, m, { base_change: head.id, base_tree: head.tree }, `sync to ${id('C', head.id)}`);
    return trim({
      tree: m.tree,
      new_on_trunk: news.map((c) => `${id('C', c.id)} by ${c.agent}: ${c.summary}`),
      merged_with_yours: m.merged,
      kept_both: m.keptBoth.map((k) => `${k.path}:${k.line}`),
      conflicts,
      next: conflicts.length
        ? ['Resolve each conflict in the files so both intents survive, then save. trunk_side says why the other side changed it.']
        : m.merged.length || m.keptBoth.length ? ['Run your tests: files merged by lines can still disagree in meaning.'] : undefined,
    });
  });
}

/** Moves edits made in a directory whose workspace already landed into the new workspace. */
export function carry(ctx: Ctx, a: { workspace: string; from: string; edits: Record<string, [FileKind, string] | null> }) {
  const { repo } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    const mine = applyEdits(repo, a.from, a.edits);
    const m = mergeTrees(repo.objects, a.from, mine, w.tree, mergeOptions(repo, w));
    adopt(repo, w, m, { base_change: w.base_change, base_tree: w.base_tree }, 'edits made before start');
    return trim({ tree: m.tree, conflicts: viewConflicts(repo, m.conflicts, w.base_change, 'line') });
  });
}

// --- Going back, and stopping ---

export function undo(ctx: Ctx, a: { workspace: string; to?: string }) {
  const { repo } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    type Row = { id: number; workspace: number; parent: number | null; base_change: number; base_tree: string; tree: string; conflicts: string; note: string; at: number };
    const rows = repo.db.all<Row>('SELECT * FROM checkpoints WHERE workspace = ? ORDER BY id DESC', w.id);
    const find = (n: number | null | undefined) => rows.find((r) => r.id === n);
    let target = find(a.to ? num('K', a.to) : w.checkpoint);
    // Back along the states this one came from. Edits that were undone before are not among them.
    if (!a.to) while (target && target.tree === w.tree) target = find(target.parent);
    const list = rows.slice(0, 15).map((r) => trim({ checkpoint: id('K', r.id), note: r.note, ago: ago(r.at), current: r.id === (target?.id ?? w.checkpoint) || undefined }));
    if (!target) {
      fail('nothing_to_undo', a.to ? `${a.to} is not a checkpoint of ${id('W', w.id)}.` : 'This is the oldest state.', { data: { checkpoints: list } });
    }
    restore(repo, { ...w, base_change: target.base_change, base_tree: target.base_tree, tree: target.tree, conflicts: target.conflicts, checkpoint: target.id });
    repo.event('undo', w.agent, id('W', w.id), id('K', target.id));
    return { tree: target.tree, now_at: id('K', target.id), checkpoints: list, next: ['Nothing is lost: undo with to="K…" goes to any of these, forward or back.'] };
  });
}

export function drop(ctx: Ctx, a: { workspace?: string; note?: string; discard?: boolean }) {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const w = ownWorkspace(ctx, a.workspace);
    if (a.note) repo.db.run('UPDATE workspaces SET note = ? WHERE id = ?', a.note, w.id);
    const task = repo.task(w.task);
    closeWork(repo, task, a.discard ? 'discarded' : 'dropped', agent.name);
    repo.db.run(`UPDATE tasks SET state = 'open', assignee = NULL, updated = ? WHERE id = ?`, Date.now(), task.id);
    repo.event('dropped', agent.name, id('T', task.id), a.note ?? '');
    return {
      dropped: id('T', task.id),
      message: a.discard ? 'The task is open again. The next agent starts fresh.' : 'The task is open again. The next agent gets your saved work and note.',
    };
  });
}

/** For the client: is this workspace still in use, and at which state? */
export function workspaceState(ctx: Ctx, a: { workspace: string }) {
  const w = ctx.repo.workspace(num('W', a.workspace));
  return { state: w.agent === ctx.agent.name ? w.state : 'orphaned', tree: w.tree };
}

/** Appends changes from elsewhere to trunk, such as a Git history. Files that can't be stored are left out. */
export function importChanges(ctx: Ctx, a: {
  changes: { summary: string; why?: string; author?: string; at?: number; git?: string; edits: Record<string, [FileKind, string] | null> }[];
}) {
  const { repo, agent } = ctx;
  const clashes = new Set<string>();
  repo.db.tx(() => {
    for (const c of a.changes) {
      let edits = readEdits(repo, c.edits, false);
      let applied = repo.objects.apply(repo.head().tree, edits);
      while (applied.collisions.length) {
        for (const path of applied.collisions) clashes.add(path);
        edits = edits.filter((e) => !applied.collisions.includes(e.path));
        applied = repo.objects.apply(repo.head().tree, edits);
      }
      repo.addChange({
        kind: 'import', tree: applied.tree, agent: { name: c.author ?? agent.name, role: 'human', model: '' },
        summary: c.summary, why: c.why ?? '', at: c.at, extra: c.git ? { git: c.git } : {},
      });
    }
  });
  repo.event('imported', agent.name, id('C', repo.head().id), `${a.changes.length} changes`);
  return { trunk: id('C', repo.head().id), clashes: [...clashes] };
}
