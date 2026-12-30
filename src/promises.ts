import { fail } from './errors.ts';
import { checkPath, overlaps } from './paths.ts';
import type { PromiseRow, Repo, WorkspaceRow } from './repo.ts';
import { audience, tell, type Ctx } from './talk.ts';
import { ago, id, num, some, trim } from './util.ts';

/*
 * A promise is a piece of code that will exist: a signature, a route, a type. Others build against
 * it before it is written. The hub checks it when the work lands, so nobody relies on mere words.
 */

export const viewPromise = (p: PromiseRow) => trim({
  id: id('P', p.id), by: p.agent, path: p.path, code: p.code, note: p.note, task: p.task && id('T', p.task),
  state: p.state === 'open' ? 'not on trunk yet' : p.state === 'kept' ? `on trunk since ${id('C', p.change!)}` : p.state, ago: ago(p.at),
});

/** Compares code by its words, so that formatting doesn't matter. */
const words = (code: string) => code.replace(/\s+/g, ' ').replace(/ ?([^\w\s]) ?/g, '$1').trim();

const told = (p: PromiseRow) => JSON.parse(p.told) as string[];

function inform(repo: Repo, p: PromiseRow, body: string) {
  const readers = told(p).filter((name) => name !== p.agent);
  if (readers.length) tell(repo, readers, { from: p.agent, target: readers.join(', '), kind: 'info', body, refs: [id('P', p.id)] });
}

export function promise(ctx: Ctx, a: {
  path?: string; code?: string; note?: string; to?: string[]; replaces?: string; withdraw?: string;
}) {
  const { repo, agent } = ctx;
  return repo.db.tx(() => {
    const mine = (ref: string) => {
      const p = repo.promise(num('P', ref));
      if (p.agent !== agent.name) fail('not_yours', `${id('P', p.id)} was made by ${p.agent}.`, { status: 403 });
      if (p.state !== 'open') fail('promise_closed', `${id('P', p.id)} is ${p.state}.`, { status: 409 });
      return p;
    };
    if (a.withdraw) {
      const p = mine(a.withdraw);
      repo.db.run(`UPDATE promises SET state = 'withdrawn' WHERE id = ?`, p.id);
      inform(repo, p, `I take back ${id('P', p.id)}: ${p.path} will not have \`${p.code}\`.${a.note ? ` ${a.note}` : ''}`);
      return { withdrawn: id('P', p.id), told: told(p) };
    }
    const old = a.replaces ? mine(a.replaces) : undefined;
    const path = checkPath(a.path ?? old?.path);
    const code = a.code?.trim();
    if (!code) fail('empty_promise', 'Put the exact code others can rely on in "code", such as a function signature.');
    const w = repo.db.get<WorkspaceRow>(`SELECT * FROM workspaces WHERE agent = ? AND state = 'active' ORDER BY updated DESC LIMIT 1`, agent.name);
    const readers = [...new Set([...(old ? told(old) : []), ...(a.to ?? []).flatMap((to) => audience(repo, to).readers)])].filter((n) => n !== agent.name);
    const n = repo.db.run(
      `INSERT INTO promises (agent, workspace, task, path, code, note, state, told, at) VALUES (?, ?, ?, ?, ?, ?, 'open', ?, ?)`,
      agent.name, w?.id ?? null, w?.task ?? null, path, code, a.note ?? old?.note ?? '', JSON.stringify(readers), Date.now(),
    ).id;
    const p = repo.promise(n);
    if (old) repo.db.run(`UPDATE promises SET state = 'replaced' WHERE id = ?`, old.id);
    inform(repo, p, old
      ? `${id('P', old.id)} changed. ${path} will have \`${code}\` instead of \`${old.code}\`.${p.note ? ` ${p.note}` : ''}`
      : `You can build against this now: ${path} will have \`${code}\`.${p.note ? ` ${p.note}` : ''}`);
    repo.event('promise', agent.name, id('P', n), `${path}: ${code}`);
    return trim({ promise: id('P', n), told: readers, checked: `When your work lands, ${path} must contain this code.` });
  });
}

/** Open promises of others that matter to these paths or tasks. Whoever sees one hears when it changes. */
export function promisesFor(repo: Repo, agent: string, patterns: string[], tasks: number[]) {
  const rows = repo.db.all<PromiseRow>(`SELECT * FROM promises WHERE state = 'open' AND agent <> ? ORDER BY id DESC LIMIT 200`, agent);
  const close = rows.filter((p) => told(p).includes(agent) || (p.task && tasks.includes(p.task)) || patterns.some((q) => overlaps(q, p.path)));
  const list = (close.length ? close : rows).slice(0, 10);
  for (const p of list) {
    if (!told(p).includes(agent)) repo.db.run('UPDATE promises SET told = ? WHERE id = ?', JSON.stringify([...told(p), agent]), p.id);
  }
  return list.map(viewPromise);
}

const openPromises = (repo: Repo, workspace: number) =>
  repo.db.all<PromiseRow>(`SELECT * FROM promises WHERE workspace = ? AND state = 'open' ORDER BY id`, workspace);

function isKept(repo: Repo, tree: string, p: PromiseRow): boolean {
  const file = repo.objects.file(tree, p.path);
  return !!file && words(repo.objects.blob(file.hash).toString('utf8')).includes(words(p.code));
}

/** Refuses to finish work that others were told to rely on, and that isn't there. */
export function demandPromises(repo: Repo, workspace: number, tree: string) {
  const broken = openPromises(repo, workspace).filter((p) => !isKept(repo, tree, p));
  if (!broken.length) return;
  const readers = [...new Set(broken.flatMap(told))];
  fail('promise_broken', `You promised code that is not there: ${some(broken.map((p) => `${id('P', p.id)} in ${p.path}`))}.`, {
    status: 409,
    data: { promises: broken.map(viewPromise) },
    next: [
      'Make the file contain exactly that code, then land again.',
      `If you changed your mind, call promise with replaces="${id('P', broken[0]!.id)}" and the new code${readers.length ? `, so ${some(readers)} will know` : ''}.`,
    ],
  });
}

export function keepPromises(repo: Repo, workspace: number, tree: string, change: number) {
  for (const p of openPromises(repo, workspace)) {
    if (!isKept(repo, tree, p)) continue;
    repo.db.run(`UPDATE promises SET state = 'kept', change = ? WHERE id = ?`, change, p.id);
    inform(repo, p, `${id('P', p.id)} is on trunk now (${id('C', change)}): ${p.path} has \`${p.code}\`. Call sync to get it.`);
  }
}
