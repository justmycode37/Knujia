import { hunks, matchBlocks, splitLines, unifiedHunks } from './diff.ts';
import { fail } from './errors.ts';
import { renames } from './merge.ts';
import type { Delta, FileRef, Objects } from './objects.ts';
import { cleanPattern, covers, overlaps } from './paths.ts';
import type { ChangeRow, MessageRow, NoteRow, Repo, TaskRow } from './repo.ts';
import { viewMessage, type Ctx } from './talk.ts';
import { ago, id, num, short, trim } from './util.ts';

// --- Notes: what the project has learned ---

export const viewNote = (n: NoteRow, max = 1200) => trim({
  id: id('N', n.id), kind: n.kind, title: n.title, body: short(n.body, max), paths: JSON.parse(n.paths) as string[],
  by: n.agent, ago: ago(n.at), replaced_by: n.replaced_by && id('N', n.replaced_by),
});

export function addNote(ctx: Ctx, a: { title: string; body: string; kind?: string; paths?: string[]; replaces?: string }) {
  const { repo, agent } = ctx;
  if (!a.title.trim() || !a.body.trim()) fail('empty_note', 'A note needs a title and a body.');
  return repo.db.tx(() => {
    const old = a.replaces ? repo.note(num('N', a.replaces)) : undefined;
    const paths = a.paths?.map(cleanPattern) ?? (old ? (JSON.parse(old.paths) as string[]) : []);
    const task = repo.db.get<{ task: number }>(
      `SELECT task FROM workspaces WHERE agent = ? AND state = 'active' ORDER BY updated DESC LIMIT 1`, agent.name,
    )?.task;
    const n = repo.db.run(
      'INSERT INTO notes (agent, kind, title, body, paths, task, at) VALUES (?, ?, ?, ?, ?, ?, ?)',
      agent.name, a.kind ?? old?.kind ?? 'gotcha', a.title.trim(), a.body, JSON.stringify(paths), task ?? null, Date.now(),
    ).id;
    if (old) repo.db.run('UPDATE notes SET replaced_by = ? WHERE id = ?', n, old.id);
    repo.event('note', agent.name, id('N', n), a.title.trim());
    return {
      note: id('N', n),
      shown_to: paths.length ? `whoever works on ${paths.join(', ')}` : 'everyone who starts a task',
    };
  });
}

/** Notes for someone about to work on these paths: the specific ones first, then the general ones. */
export function notesFor(repo: Repo, patterns: string[], limit = 8) {
  const rows = repo.db.all<NoteRow>('SELECT * FROM notes WHERE replaced_by IS NULL ORDER BY id DESC');
  const about = (n: NoteRow) => (JSON.parse(n.paths) as string[]).some((p) => patterns.some((q) => overlaps(p, q)));
  const general = (n: NoteRow) => n.paths === '[]';
  return [...rows.filter(about), ...rows.filter(general)].slice(0, limit).map((n) => viewNote(n, 600));
}

// --- Changes ---

export const viewChange = (c: ChangeRow) => trim({
  change: id('C', c.id), by: c.agent, task: c.task && id('T', c.task), summary: c.summary, why: c.why, rejected: c.rejected, ago: ago(c.at),
});

/** The latest changes to any of these paths, newest first. */
export function recentChanges(repo: Repo, patterns: string[], limit: number) {
  if (!patterns.length) return [];
  const rows = repo.db.all<{ change: number; path: string }>('SELECT change, path FROM change_paths ORDER BY change DESC LIMIT 5000');
  const found = new Set<number>();
  for (const row of rows) {
    if (found.size === limit && !found.has(row.change)) break;
    if (patterns.some((p) => covers(p, row.path))) found.add(row.change);
  }
  return [...found].map((n) => viewChange(repo.change(n)));
}

/** Every version of a file, newest first, followed through moves. */
function versions(repo: Repo, path: string): { change: ChangeRow; path: string; before: string | null; after: string | null }[] {
  const out = [];
  let at = path;
  let below = Infinity;
  for (;;) {
    const row = repo.db.get<{ change: number; before: string | null; after: string | null; moved_from: string | null }>(
      'SELECT change, before, after, moved_from FROM change_paths WHERE path = ? AND change < ? ORDER BY change DESC LIMIT 1',
      at, Number.isFinite(below) ? below : Number.MAX_SAFE_INTEGER,
    );
    if (!row) return out;
    const from = row.moved_from;
    const before = from
      ? repo.db.get<{ before: string | null }>('SELECT before FROM change_paths WHERE path = ? AND change = ?', from, row.change)?.before ?? null
      : row.before;
    out.push({ change: repo.change(row.change), path: at, before, after: row.after });
    at = from ?? at;
    below = row.change;
  }
}

const textOf = (repo: Repo, hash: string | null) => (hash ? splitLines(repo.objects.blob(hash).toString('utf8')) : []);

/** The changes behind a range of lines, newest first: who, why, and what the lines were before. */
function story(repo: Repo, path: string, from: number, to: number, limit: number) {
  const list = versions(repo, path);
  const current = list[0]?.after;
  if (!current) fail('not_found', `${path} is not on trunk.`, { status: 404 });
  const total = textOf(repo, current).length;
  if (from > total) fail('bad_line', `${path} has ${total} lines.`);
  // The range as [start, end) in the version being looked at, moved back through each change.
  let start = from - 1;
  let end = Math.min(to, total);
  const out = [];
  for (const v of list) {
    if (out.length === limit || start >= end) break;
    const before = textOf(repo, v.before);
    const after = textOf(repo, v.after);
    const touching = hunks(before, after).filter((h) => (h.b0 < end && h.b1 > start) || (h.b0 === h.b1 && h.b0 > start && h.b0 < end));
    if (touching.length) {
      const was = touching.flatMap((h) => before.slice(h.a0, h.a1)).join('');
      out.push({ ...viewChange(v.change), was: short(was, 600) || undefined, ...(v.path !== path && { path: v.path }) });
    }
    const back = (line: number, isEnd: boolean) => {
      // Lines that exist in both map across. A changed line maps to the edge of what it replaced.
      let last = { a: 0, b: 0 };
      for (const m of [...matchBlocks(before, after), { a: before.length, b: after.length, len: 0 }]) {
        if (isEnd ? line <= m.b : line < m.b) return isEnd ? (line > last.b ? m.a : last.a) : last.a;
        if (line <= m.b + m.len) return m.a + (line - m.b);
        last = { a: m.a + m.len, b: m.b + m.len };
      }
      return before.length;
    };
    [start, end] = [back(start, false), back(end, true)];
  }
  return out;
}

export function history(ctx: Ctx, a: { path?: string; lines?: string; query?: string; limit?: number }) {
  const { repo } = ctx;
  const limit = Math.min(a.limit ?? 10, 100);
  if (a.lines) {
    const m = /^(\d+)(?:\s*-\s*(\d+))?$/.exec(a.lines.trim());
    if (!a.path || !m) fail('bad_line', 'Pass path together with lines, such as path="src/a.ts" and lines="10-20".');
    const from = Math.max(1, Number(m[1]));
    return { path: a.path, lines: a.lines, changes: story(repo, a.path, from, Math.max(from, Number(m[2] ?? from)), limit) };
  }
  if (a.query) return search(repo, a.query, limit, a.path);
  if (a.path) {
    const exact = versions(repo, a.path).slice(0, limit);
    if (exact.length) return { path: a.path, changes: exact.map((v) => ({ ...viewChange(v.change), ...(v.path !== a.path && { path: v.path }) })) };
    return { path: a.path, changes: recentChanges(repo, [cleanPattern(a.path)], limit) };
  }
  return { changes: repo.db.all<ChangeRow>('SELECT * FROM changes ORDER BY id DESC LIMIT ?', limit).map(viewChange) };
}

/** Finds rows that contain every word of the query. */
function search(repo: Repo, query: string, limit: number, path?: string) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean).slice(0, 8);
  if (!words.length) fail('empty_query', 'The query is empty.');
  const like = words.map((w) => `%${w.replace(/[\\%_]/g, '\\$&')}%`);
  const find = <T>(table: string, columns: string[]) => {
    const text = `lower(${columns.map((c) => `${c}`).join(` || ' ' || `)})`;
    return repo.db.all<T>(
      `SELECT * FROM ${table} WHERE ${like.map(() => `${text} LIKE ? ESCAPE '\\'`).join(' AND ')} ORDER BY id DESC LIMIT 200`, ...like,
    );
  };
  const near = path ? cleanPattern(path) : undefined;
  const changes = find<ChangeRow>('changes', ['summary', 'why', 'rejected'])
    .filter((c) => !near || repo.changedPaths(c.id).some((p) => covers(near, p)));
  return trim({
    changes: changes.slice(0, limit).map(viewChange),
    notes: find<NoteRow>('notes', ['title', 'body']).slice(0, limit).map((n) => viewNote(n, 400)),
    tasks: find<TaskRow>('tasks', ['title', 'spec', 'result']).slice(0, limit).map((t) => trim({ id: id('T', t.id), title: t.title, state: t.state, result: t.result })),
    messages: find<MessageRow>('messages', ['body']).slice(0, limit).map((m) => ({ ...viewMessage(m), body: short(m.body, 300) })),
  });
}

// --- Diffs ---

const isBinary = (data: Buffer) => data.subarray(0, 8000).includes(0);

export type FileDiff = { path: string; from?: string; status: 'added' | 'deleted' | 'changed' | 'moved'; add: number; del: number; text: string };

function fileDiff(objects: Objects, d: Delta, movedFrom: { path: string; file: FileRef } | undefined): FileDiff {
  const before = d.before ?? movedFrom?.file ?? null;
  const load = (file: FileRef | null) => (file ? objects.blob(file.hash) : Buffer.alloc(0));
  const [a, b] = [load(before), load(d.after)];
  const status = movedFrom ? 'moved' : !d.before ? 'added' : !d.after ? 'deleted' : 'changed';
  const head = [
    `--- ${before ? `a/${movedFrom?.path ?? d.path}` : '/dev/null'}\n`,
    `+++ ${d.after ? `b/${d.path}` : '/dev/null'}\n`,
  ].join('');
  const mode = before && d.after && before.kind !== d.after.kind ? `(${KIND_NAMES[before.kind]} became ${KIND_NAMES[d.after.kind]})\n` : '';
  const base = { path: d.path, ...(movedFrom && { from: movedFrom.path }), status } as const;
  if (isBinary(a) || isBinary(b)) {
    return { ...base, add: 0, del: 0, text: `${head}${mode}(binary, ${a.length} to ${b.length} bytes)\n` };
  }
  const body = unifiedHunks(a.toString('utf8'), b.toString('utf8'));
  const count = (sign: string) => body.split('\n').filter((l) => l.startsWith(sign)).length;
  return { ...base, add: count('+'), del: count('-'), text: head + mode + body };
}
const KIND_NAMES = { f: 'file', x: 'executable', l: 'symlink' } as const;

export function diffTrees(objects: Objects, from: string, to: string, pattern?: string): FileDiff[] {
  const deltas = objects.diff(from, to);
  const moved = renames(objects, deltas);
  const gone = new Set(moved.values());
  const byPath = new Map(deltas.map((d) => [d.path, d]));
  return deltas
    .filter((d) => !(gone.has(d.path) && !d.after))
    .filter((d) => !pattern || covers(pattern, d.path) || covers(pattern, moved.get(d.path) ?? d.path))
    .map((d) => {
      const source = moved.get(d.path);
      return fileDiff(objects, d, source ? { path: source, file: byPath.get(source)!.before! } : undefined);
    });
}

/** A diff that fits in an agent's context. What doesn't fit is listed, not silently cut. */
export function viewDiff(files: FileDiff[], max = 40_000) {
  let left = max;
  const shown: string[] = [];
  const omitted: string[] = [];
  for (const f of files) {
    if (f.text.length <= left) {
      shown.push(f.text);
      left -= f.text.length;
    } else omitted.push(f.path);
  }
  return trim({
    files: files.map((f) => `${f.path} +${f.add} -${f.del}${f.status === 'changed' ? '' : ` ${f.status}`}${f.from ? ` from ${f.from}` : ''}`),
    diff: shown.join('') || (files.length ? undefined : 'No differences.'),
    too_long: omitted,
    next: omitted.length ? [`Ask for one at a time with path="${omitted[0]}".`] : undefined,
  });
}
