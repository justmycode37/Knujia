import { createHash } from 'node:crypto';
import { zstdCompressSync, zstdDecompressSync } from 'node:zlib';
import type { Db } from './db.ts';
import { fail } from './errors.ts';
import { foldName } from './paths.ts';

/** f: file, x: executable file, l: symlink (its content is the target). */
export type FileKind = 'f' | 'x' | 'l';
export type FileRef = { kind: FileKind; hash: string };
export type Entry = [name: string, kind: FileKind | 'd', hash: string];
/** Sets a path to a file, or removes it. */
export type Edit = { path: string; file: FileRef | null };
export type Delta = { path: string; before: FileRef | null; after: FileRef | null };

export const OBJECT_SCHEMA = `
CREATE TABLE IF NOT EXISTS blobs (hash TEXT PRIMARY KEY, size INTEGER NOT NULL, zstd INTEGER NOT NULL, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS trees (hash TEXT PRIMARY KEY, entries TEXT NOT NULL);
`;

export const isHash = (value: unknown): value is string =>
  typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
export const hashBlob = (data: Uint8Array) => createHash('sha256').update(data).digest('hex');
export const sameFile = (a: FileRef | null | undefined, b: FileRef | null | undefined) =>
  a?.hash === b?.hash && a?.kind === b?.kind;

const hashTree = (entries: string) => createHash('sha256').update('tree\0').update(entries).digest('hex');
export const EMPTY_TREE = hashTree('[]');

/**
 * Content-addressed files and directories. A directory's hash covers everything below it, so
 * unchanged directories are shared between snapshots and skipped when comparing them.
 */
export class Objects {
  #db: Db;
  #trees = new Map<string, Entry[]>();

  constructor(db: Db) {
    this.#db = db;
    this.putTree([]);
  }

  putBlob(data: Uint8Array): string {
    const hash = hashBlob(data);
    if (!this.hasBlob(hash)) {
      const packed = data.length > 128 ? zstdCompressSync(data) : data;
      const zstd = packed.length < data.length;
      this.#db.run(
        'INSERT OR IGNORE INTO blobs VALUES (?, ?, ?, ?)',
        hash, data.length, zstd ? 1 : 0, zstd ? packed : data,
      );
    }
    return hash;
  }

  hasBlob(hash: string): boolean {
    return !!this.#db.get('SELECT 1 FROM blobs WHERE hash = ?', hash);
  }

  blob(hash: string): Buffer {
    const row = this.#db.get<{ zstd: number; data: Uint8Array }>('SELECT zstd, data FROM blobs WHERE hash = ?', hash);
    if (!row) fail('missing_object', `File content ${hash.slice(0, 12)} is not in the store.`, { status: 404 });
    return row.zstd ? zstdDecompressSync(row.data) : Buffer.from(row.data);
  }

  blobSize(hash: string): number {
    return this.#db.get<{ size: number }>('SELECT size FROM blobs WHERE hash = ?', hash)?.size ?? 0;
  }

  putTree(entries: Entry[]): string {
    const sorted = [...entries].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    const json = JSON.stringify(sorted);
    const hash = hashTree(json);
    this.#db.run('INSERT OR IGNORE INTO trees VALUES (?, ?)', hash, json);
    return hash;
  }

  tree(hash: string): Entry[] {
    let entries = this.#trees.get(hash);
    if (!entries) {
      const row = this.#db.get<{ entries: string }>('SELECT entries FROM trees WHERE hash = ?', hash);
      if (!row) fail('missing_object', `Directory ${hash.slice(0, 12)} is not in the store.`, { status: 404 });
      entries = JSON.parse(row.entries) as Entry[];
      if (this.#trees.size > 5000) this.#trees.clear();
      this.#trees.set(hash, entries);
    }
    return entries;
  }

  file(tree: string, path: string): FileRef | null {
    const parts = path.split('/');
    let at = tree;
    for (const [i, part] of parts.entries()) {
      const entry = this.tree(at).find((e) => e[0] === part);
      if (!entry) return null;
      const last = i === parts.length - 1;
      if (entry[1] === 'd') {
        if (last) return null;
        at = entry[2];
      } else return last ? { kind: entry[1], hash: entry[2] } : null;
    }
    return null;
  }

  /** Every file in a snapshot, by path. */
  files(tree: string): Map<string, FileRef> {
    return new Map(this.diff(EMPTY_TREE, tree).map((d) => [d.path, d.after!]));
  }

  diff(from: string, to: string): Delta[] {
    const out: Delta[] = [];
    this.#diff(from, to, '', out);
    return out;
  }

  #diff(from: string | null, to: string | null, prefix: string, out: Delta[]) {
    if (from === to) return;
    const a = new Map((from ? this.tree(from) : []).map((e) => [e[0], e]));
    const b = new Map((to ? this.tree(to) : []).map((e) => [e[0], e]));
    for (const name of [...new Set([...a.keys(), ...b.keys()])].sort()) {
      const x = a.get(name);
      const y = b.get(name);
      if (x && y && x[1] === y[1] && x[2] === y[2]) continue;
      const file = (e: Entry | undefined) => (e && e[1] !== 'd' ? { kind: e[1], hash: e[2] } : null);
      const before = file(x);
      const after = file(y);
      if (before || after) out.push({ path: prefix + name, before, after });
      if (x?.[1] === 'd' || y?.[1] === 'd') {
        this.#diff(x?.[1] === 'd' ? x[2] : null, y?.[1] === 'd' ? y[2] : null, `${prefix}${name}/`, out);
      }
    }
  }

  /**
   * Applies edits to a snapshot, rebuilding only the directories they touch. `collisions` lists
   * edits that can't stand: a file where a directory is, or two names that differ only by case.
   */
  apply(tree: string, edits: Edit[]): { tree: string; collisions: string[] } {
    const collisions = new Set<string>();
    const root = this.#apply(tree, edits.map((e) => ({ ...e, parts: e.path.split('/') })), 0, collisions);
    return { tree: root ?? EMPTY_TREE, collisions: [...collisions] };
  }

  #apply(tree: string | null, edits: (Edit & { parts: string[] })[], depth: number, collisions: Set<string>): string | null {
    const entries = new Map((tree ? this.tree(tree) : []).map((e) => [e[0], e]));
    const byName = Map.groupBy(edits, (e) => e.parts[depth]!);
    for (const [name, group] of byName) {
      const own = group.findLast((e) => e.parts.length === depth + 1);
      const below = group.filter((e) => e.parts.length > depth + 1);
      if (own && !own.file && entries.get(name)?.[1] !== 'd') entries.delete(name);
      if (below.length) {
        const current = entries.get(name);
        if (current && current[1] !== 'd') {
          for (const e of below) if (e.file) collisions.add(e.path);
        } else {
          const sub = this.#apply(current?.[2] ?? null, below, depth + 1, collisions);
          if (sub) entries.set(name, [name, 'd', sub]);
          else entries.delete(name);
        }
      }
      if (own?.file) {
        if (entries.get(name)?.[1] === 'd') collisions.add(own.path);
        else entries.set(name, [name, own.file.kind, own.file.hash]);
      }
    }
    const folded = Map.groupBy(entries.keys(), foldName);
    for (const names of folded.values()) {
      if (names.length < 2) continue;
      for (const name of names) for (const e of byName.get(name) ?? []) if (e.file) collisions.add(e.path);
    }
    return entries.size ? this.putTree([...entries.values()]) : null;
  }
}
