import {
  chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync,
  renameSync, rmdirSync, rmSync, symlinkSync, writeFileSync, type Stats,
} from 'node:fs';
import { dirname, join } from 'node:path';
import { Ignore, IGNORE_FILES } from './ignore.ts';
import { EMPTY_TREE, hashBlob, sameFile, type FileKind, type FileRef } from './objects.ts';
import { foldName, isReservedName, pathProblem } from './paths.ts';

/** New state of each edited path, or null if it was deleted. */
export type Edits = Record<string, [FileKind, string] | null>;

/** What was on disk when we last looked, so unchanged files don't have to be read again. No tool can set the ctime back. */
type Known = FileRef & { size: number; ctime: number; ino: number };

/** Files changed this recently may change again without a new timestamp, so they are always read. */
const FRESH_MS = 50;

/** A directory that mirrors a snapshot. Finds what was edited in it, and moves it to other snapshots. */
export class Folder {
  readonly dir: string;
  /** The snapshot this directory was last known to hold. */
  tree = EMPTY_TREE;
  #store: string;
  #known = new Map<string, Known>();
  #lookedAt = 0;

  /** `store` holds the index and backups. It must be on the same disk. */
  constructor(dir: string, store: string) {
    this.dir = dir;
    this.#store = store;
    mkdirSync(dir, { recursive: true });
    mkdirSync(store, { recursive: true });
    this.reload();
  }

  get #indexFile() {
    return join(this.#store, 'index.json');
  }

  /** Reads the index again, in case another process moved this directory on. */
  reload() {
    if (!existsSync(this.#indexFile)) return;
    const index = JSON.parse(readFileSync(this.#indexFile, 'utf8')) as { tree: string; at: number; files: [string, FileKind, string, number, number, number][] };
    this.tree = index.tree;
    this.#lookedAt = index.at;
    this.#known = new Map(index.files.map(([path, kind, hash, size, ctime, ino]) => [path, { kind, hash, size, ctime, ino }]));
  }

  #persist() {
    const files = [...this.#known].map(([path, k]) => [path, k.kind, k.hash, k.size, k.ctime, k.ino]);
    const temp = `${this.#indexFile}.${process.pid}`;
    writeFileSync(temp, JSON.stringify({ tree: this.tree, at: this.#lookedAt, files }));
    renameSync(temp, this.#indexFile);
  }

  path = (path: string) => join(this.dir, path);

  // --- Finding edits ---

  /** Compares the directory with the snapshot it came from. */
  scan(): { edits: Edits; skipped: string[] } {
    const { seen, skipped } = this.#look();
    const edits: Edits = {};
    for (const [path, k] of seen) if (!sameFile(this.#known.get(path), k)) edits[path] = [k.kind, k.hash];
    for (const path of this.#known.keys()) if (!seen.has(path)) edits[path] = null;
    return { edits, skipped };
  }

  /** Records that the edits a scan found are now part of `tree`. */
  saved(tree: string, edits: Edits) {
    for (const [path, file] of Object.entries(edits)) {
      if (!file) this.#known.delete(path);
      // No timestamp: the next look reads the file again, in case it changed after the scan.
      else this.#known.set(path, { kind: file[0], hash: file[1], size: -1, ctime: 0, ino: 0 });
    }
    this.tree = tree;
    this.#refresh();
    this.#persist();
  }

  /** Declares that this directory should hold a snapshot, whatever is in it. Differences show up as edits. */
  adopt(tree: string, files: Map<string, FileRef>) {
    this.#known = new Map([...files].map(([path, file]) => [path, { ...file, size: -1, ctime: 0, ino: 0 }]));
    this.tree = tree;
    this.#refresh();
    this.#persist();
  }

  /** Throws edits away. The next checkout puts the snapshot's own files back. */
  discard(edits: Edits) {
    for (const path of Object.keys(edits)) {
      if (this.#insideFolder(path)) rmSync(this.path(path), { force: true, recursive: true });
      this.#known.delete(path);
    }
  }

  /** Fills in timestamps for files whose content still matches. */
  #refresh() {
    const now = Date.now();
    for (const [path, k] of this.#known) {
      if (k.size >= 0) continue;
      const found = this.#file(path, undefined);
      if (sameFile(found, k)) this.#known.set(path, found!);
    }
    this.#lookedAt = now;
  }

  #look(): { seen: Map<string, Known>; skipped: string[] } {
    const seen = new Map<string, Known>();
    const skipped: string[] = [];
    const walk = (dir: string, ignore: Ignore) => {
      const entries = readdirSync(this.path(dir), { withFileTypes: true });
      for (const name of IGNORE_FILES) {
        if (entries.some((e) => e.name === name && e.isFile())) {
          ignore = ignore.with(dir, readFileSync(this.path(dir ? `${dir}/${name}` : name), 'utf8'));
        }
      }
      for (const entry of entries) {
        if (isReservedName(entry.name)) continue;
        const path = dir ? `${dir}/${entry.name}` : entry.name;
        const isDir = entry.isDirectory();
        if (!isDir && !entry.isFile() && !entry.isSymbolicLink()) continue;
        // A file that is already versioned stays versioned, even when a rule now ignores it.
        if (ignore.ignores(path, isDir) && !this.#known.has(path)) continue;
        if (pathProblem(path)) skipped.push(path);
        else if (isDir) walk(path, ignore);
        else {
          const file = this.#file(path, this.#known.get(path));
          if (file) seen.set(path, file);
        }
      }
    };
    walk('', new Ignore());
    // Versioned files inside an ignored directory were not visited above.
    const missing = [...this.#known.keys()].filter((path) => !seen.has(path));
    if (missing.length) {
      // On a disk that ignores case, a renamed file still answers to its old name.
      const names = new Set([...seen.keys()].map(foldName));
      for (const path of missing) {
        if (names.has(foldName(path)) || !this.#insideFolder(path)) continue;
        const file = this.#file(path, this.#known.get(path));
        if (file) seen.set(path, file);
      }
    }
    return { seen, skipped };
  }

  /** Whether every directory above a path is a real one. A link could lead out of the folder. */
  #insideFolder(path: string): boolean {
    for (let dir = dirname(path); dir !== '.'; dir = dirname(dir)) {
      if (!stat(this.path(dir))?.isDirectory()) return false;
    }
    return true;
  }

  #file(path: string, known: Known | undefined): Known | undefined {
    const full = this.path(path);
    const s = stat(full);
    if (!s || (!s.isFile() && !s.isSymbolicLink())) return undefined;
    const kind: FileKind = s.isSymbolicLink() ? 'l' : s.mode & 0o100 ? 'x' : 'f';
    const facts = { kind, size: s.size, ctime: s.ctimeMs, ino: s.ino };
    if (known && known.kind === kind && known.size === s.size && known.ctime === s.ctimeMs && known.ino === s.ino
      && s.ctimeMs < this.#lookedAt - FRESH_MS) return known;
    try {
      return { ...facts, hash: hashBlob(this.read(path, kind)) };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
      throw error;
    }
  }

  read(path: string, kind: FileKind): Buffer {
    return kind === 'l' ? readlinkSync(this.path(path), { encoding: 'buffer' }) : readFileSync(this.path(path));
  }

  // --- Moving to another snapshot ---

  /** Paths whose content must be fetched to reach `target`. */
  needs(target: Map<string, FileRef>): string[] {
    const hashes = new Set<string>();
    for (const [path, file] of target) if (this.#known.get(path)?.hash !== file.hash) hashes.add(file.hash);
    return [...hashes];
  }

  /**
   * Brings the directory to a snapshot, touching only files that differ. Anything on disk that
   * isn't part of the current snapshot is moved to a backup, never overwritten.
   */
  checkout(tree: string, target: Map<string, FileRef>, blob: (hash: string) => Buffer): { written: string[]; removed: string[]; backup?: string; backed_up: string[] } {
    const backup = join(this.#store, 'backup', new Date().toISOString().replace(/[:.]/g, '-'));
    const backedUp: string[] = [];
    const keep = (path: string) => {
      const to = join(backup, path);
      mkdirSync(dirname(to), { recursive: true });
      renameSync(this.path(path), to);
      backedUp.push(path);
    };
    /** Clears whatever is at a path, keeping a copy unless it is what we put there. */
    const clear = (path: string) => {
      const s = stat(this.path(path));
      if (!s) return;
      if (s.isDirectory()) {
        // Directories only hold up a file when something in them isn't ours.
        if (!prune(this.path(path))) keep(path);
      } else if (sameFile(this.#file(path, this.#known.get(path)), this.#known.get(path))) rmSync(this.path(path));
      else keep(path);
    };

    const removed: string[] = [];
    for (const path of this.#known.keys()) {
      if (target.has(path)) continue;
      if (this.#insideFolder(path)) clear(path);
      this.#known.delete(path);
      removed.push(path);
    }
    for (const path of removed) this.#pruneAbove(path);

    const written: string[] = [];
    for (const [path, file] of target) {
      const now = this.#insideFolder(path) ? this.#file(path, this.#known.get(path)) : undefined;
      if (sameFile(now, file)) {
        this.#known.set(path, now!);
        continue;
      }
      this.#makeRoom(path, clear);
      const known = this.#known.get(path);
      if (now && !sameFile(now, known)) keepCopy(this.path(path), join(backup, path), backedUp, path);
      this.#write(path, file, blob);
      this.#known.set(path, { ...file, size: -1, ctime: 0, ino: 0 });
      written.push(path);
    }
    this.tree = tree;
    this.#refresh();
    this.#persist();
    return { written, removed, backed_up: backedUp, ...(backedUp.length && { backup }) };
  }

  /** Makes sure the directories above a path are real directories, and that no directory is in its place. */
  #makeRoom(path: string, clear: (path: string) => void) {
    const parts = path.split('/');
    for (let i = 1; i < parts.length; i++) {
      const dir = parts.slice(0, i).join('/');
      const s = stat(this.path(dir));
      if (s && !s.isDirectory()) clear(dir);
      if (!s?.isDirectory()) mkdirSync(this.path(dir), { recursive: true });
    }
    if (stat(this.path(path))?.isDirectory()) clear(path);
  }

  #write(path: string, file: FileRef, blob: (hash: string) => Buffer) {
    const temp = join(this.#store, `write-${process.pid}`);
    rmSync(temp, { force: true });
    if (file.kind === 'l') symlinkSync(blob(file.hash), temp);
    else {
      writeFileSync(temp, blob(file.hash));
      chmodSync(temp, file.kind === 'x' ? 0o755 : 0o644);
    }
    renameSync(temp, this.path(path));
  }

  /** Removes directories that a deletion left empty. */
  #pruneAbove(path: string) {
    for (let dir = dirname(path); dir !== '.'; dir = dirname(dir)) {
      try {
        rmdirSync(this.path(dir));
      } catch {
        return;
      }
    }
  }
}

function stat(path: string): Stats | undefined {
  try {
    return lstatSync(path, { throwIfNoEntry: false });
  } catch (error) {
    // A file where a directory was expected.
    if ((error as NodeJS.ErrnoException).code === 'ENOTDIR') return undefined;
    throw error;
  }
}

/** Removes a directory that holds nothing but empty directories. */
function prune(dir: string): boolean {
  const empty = readdirSync(dir, { withFileTypes: true }).every((e) => e.isDirectory() && prune(join(dir, e.name)));
  if (empty) rmdirSync(dir);
  return empty;
}

function keepCopy(from: string, to: string, list: string[], path: string) {
  mkdirSync(dirname(to), { recursive: true });
  if (lstatSync(from).isSymbolicLink()) symlinkSync(readlinkSync(from), to);
  else copyFileSync(from, to);
  list.push(path);
}
