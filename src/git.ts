import { spawn, spawnSync } from 'node:child_process';
import type { Connection } from './client.ts';
import { fail } from './errors.ts';
import type { Edits } from './folder.ts';
import { hashBlob, type FileKind } from './objects.ts';
import { pathProblem } from './paths.ts';

const KINDS: Record<string, FileKind> = { '100644': 'f', '100664': 'f', '100755': 'x', '120000': 'l' };

export type GitCommit = { commit: string; author: string; at: number; summary: string; why: string; files: { path: string; kind: FileKind | null; oid: string }[] };

function git(dir: string, args: string[], input?: string): Buffer {
  const r = spawnSync('git', ['-C', dir, ...args], { input, maxBuffer: 2 ** 31 - 1 });
  if (r.error) fail('git_failed', `git could not run: ${r.error.message}`);
  if (r.status !== 0) fail('git_failed', `git ${args[0]} failed: ${r.stderr.toString().trim().slice(0, 500)}`);
  return r.stdout;
}

/** The commit a directory is on, or undefined if it isn't the top of a Git repository with commits. */
export function gitHead(dir: string): string | undefined {
  const r = spawnSync('git', ['-C', dir, 'rev-parse', '--show-cdup', '--verify', 'HEAD'], { encoding: 'utf8' });
  const [up, head] = r.stdout?.split('\n') ?? [];
  return r.status === 0 && up === '' ? head : undefined;
}

/** The main line of history, oldest first. Merged branches count as the one commit that merged them. */
export function readHistory(dir: string, limit: number): GitCommit[] {
  const out = git(dir, [
    'log', '-z', '--first-parent', '-m', '--reverse', `--max-count=${limit}`, '--raw', '-r', '--no-renames', '--no-abbrev',
    '--format=%x01%H%x02%an%x02%at%x02%B%x02', 'HEAD',
  ]).toString('utf8');
  const commits = out.split('\x01').slice(1).map((text) => {
    const [commit, author, at, message, raw] = text.split('\x02') as [string, string, string, string, string];
    const fields = raw.split('\0').map((f) => f.replace(/^\n/, '')).filter(Boolean);
    const files: GitCommit['files'] = [];
    for (let i = 0; i + 1 < fields.length; i += 2) {
      const [, mode, , oid] = fields[i]!.split(' ') as [string, string, string, string];
      files.push({ path: fields[i + 1]!, kind: KINDS[mode] ?? null, oid });
    }
    const [summary, ...rest] = message.trim().split('\n');
    return { commit, author, at: Number(at) * 1000, summary: summary || '(no message)', why: rest.join('\n').trim(), files };
  });
  if (commits.length < limit) return commits;
  // The history is longer than that. Begin with everything the first commit contained.
  const first = commits[0]!;
  const tree = git(dir, ['ls-tree', '-r', '-z', '--full-tree', first.commit]).toString('utf8').split('\0').filter(Boolean);
  first.files = tree.map((line) => {
    const [info, path] = line.split('\t') as [string, string];
    const [mode, , oid] = info.split(' ') as [string, string, string];
    return { path, kind: KINDS[mode] ?? null, oid };
  });
  return commits;
}

/** Reads the contents of many objects through one git process. */
async function* readObjects(dir: string, oids: string[]): AsyncGenerator<[string, Buffer]> {
  if (!oids.length) return;
  const child = spawn('git', ['-C', dir, 'cat-file', '--batch'], { stdio: ['pipe', 'pipe', 'ignore'] });
  child.stdin.end(`${oids.join('\n')}\n`);
  let chunks: Buffer[] = [];
  let have = 0;
  let need = 0;
  let current: { oid: string; size: number } | undefined;
  for await (const chunk of child.stdout as AsyncIterable<Buffer>) {
    chunks.push(chunk);
    have += chunk.length;
    if (have < need) continue;
    let data = Buffer.concat(chunks);
    for (;;) {
      if (!current) {
        const end = data.indexOf(10);
        if (end < 0) break;
        const [oid, type, size] = data.subarray(0, end).toString('utf8').split(' ') as [string, string, string];
        if (type === 'missing') fail('git_failed', `Git object ${oid} is missing. Is this a partial clone?`);
        current = { oid, size: Number(size) };
        data = data.subarray(end + 1);
      }
      if (data.length < current.size + 1) break;
      yield [current.oid, data.subarray(0, current.size)];
      data = data.subarray(current.size + 1);
      current = undefined;
    }
    chunks = [data];
    have = data.length;
    need = current ? current.size + 1 : 0;
  }
}

/** Brings a Git repository's history into a project. */
export async function importGit(dir: string, hub: Connection, limit: number, progress: (done: number, all: number) => void) {
  const commits = readHistory(dir, limit);
  const skipped = new Set<string>();
  for (let i = 0; i < commits.length; i += 100) {
    const batch = commits.slice(i, i + 100);
    const oids = new Set(batch.flatMap((c) => c.files.filter((f) => f.kind && !pathProblem(f.path)).map((f) => f.oid)));
    const hashes = new Map<string, string>();
    let contents = new Map<string, () => Buffer>();
    let size = 0;
    for await (const [oid, data] of readObjects(dir, [...oids])) {
      const copy = Buffer.from(data);
      const hash = hashBlob(copy);
      hashes.set(oid, hash);
      contents.set(hash, () => copy);
      size += copy.length;
      if (size > 64 * 1024 * 1024) {
        await hub.upload(contents);
        contents = new Map();
        size = 0;
      }
    }
    await hub.upload(contents);
    const changes = batch.map((c) => {
      const edits: Edits = {};
      for (const f of c.files) {
        if (pathProblem(f.path) || (f.kind === null && !/^0+$/.test(f.oid))) skipped.add(f.path);
        else edits[f.path] = f.kind ? [f.kind, hashes.get(f.oid)!] : null;
      }
      return { git: c.commit, author: c.author, at: c.at, summary: c.summary, why: c.why, edits };
    });
    const { clashes } = await hub.call('import', { changes });
    for (const path of clashes as string[]) skipped.add(path);
    progress(Math.min(i + 100, commits.length), commits.length);
  }
  return { imported: commits.length, skipped: [...skipped] };
}
