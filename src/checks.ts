import { spawn } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { Folder } from './folder.ts';
import type { Check } from './policy.ts';
import type { FileRef } from './objects.ts';
import type { Repo } from './repo.ts';
import { trim } from './util.ts';

export type CheckRow = { id: number; tree: string; name: string; run: string; ok: number; detail: string; output: string; ms: number; at: number };

export const viewCheck = (c: CheckRow, output = 0) => trim({
  name: c.name, ok: !!c.ok, seconds: Math.round(c.ms / 100) / 10, detail: c.detail,
  output: output && !c.ok ? c.output.slice(-output) : undefined,
});

/** Passed on to checks. Nothing else is: the hub's own environment may hold secrets. */
const ENV = ['PATH', 'HOME', 'USER', 'SHELL', 'LANG', 'LC_ALL', 'TMPDIR', 'TZ', 'SystemRoot', 'NODE_EXTRA_CA_CERTS', 'SSL_CERT_FILE'];
const KEEP_OUTPUT = 200_000;
/** Stored in place of a result to say: forget the one before, run it again. */
const RETRY = -1;

/**
 * Runs a project's checks on snapshots. Each result is kept for its exact snapshot, so nothing
 * is ever tested twice. Slots are directories that are reused, with what earlier runs installed.
 */
export class Checks {
  #repo: Repo;
  #dir: string;
  #free: number[] = [];
  #slots = 0;
  #running = new Map<string, { done: Promise<void>; stop: AbortController }>();

  constructor(repo: Repo, dir: string) {
    this.#repo = repo;
    this.#dir = dir;
  }

  /** The newest result of a check on a snapshot. */
  result(tree: string, check: Check): CheckRow | undefined {
    const row = this.#repo.db.get<CheckRow>('SELECT * FROM check_runs WHERE tree = ? AND run = ? ORDER BY id DESC LIMIT 1', tree, check.run);
    return row?.ok === RETRY ? undefined : row;
  }

  /** Results so far. `failed` is set at the first failure, `passed` once all have passed. */
  state(tree: string): { results: CheckRow[]; passed: boolean; failed?: CheckRow } {
    const checks = this.#repo.policy.checks;
    const results = checks.flatMap((c) => this.result(tree, c) ?? []);
    return { results, passed: results.length === checks.length && results.every((r) => r.ok), failed: results.find((r) => !r.ok) };
  }

  get running() {
    return [...this.#running.keys()];
  }

  /** Lets failed checks on a snapshot run again. The failure stays on record. */
  retry(tree: string) {
    for (const check of this.#repo.policy.checks) {
      if (this.result(tree, check)?.ok === 0) this.#save(tree, check, { ok: RETRY, detail: '', output: '', ms: 0 });
    }
  }

  #save(tree: string, check: Check, r: { ok: number; detail: string; output: string; ms: number }) {
    this.#repo.db.run(
      'INSERT INTO check_runs (tree, name, run, ok, detail, output, ms, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
      tree, check.name, check.run, r.ok, r.detail, r.output, r.ms, Date.now(),
    );
  }

  /** Runs what isn't known yet, stopping at the first failure. */
  run(tree: string): Promise<void> {
    const current = this.#running.get(tree);
    if (current) return current.done;
    const stop = new AbortController();
    const done = this.#run(tree, stop.signal).finally(() => {
      this.#running.delete(tree);
      this.#repo.event('checked', 'hub', tree.slice(0, 12));
    });
    this.#running.set(tree, { done, stop });
    return done;
  }

  cancel(tree: string) {
    this.#running.get(tree)?.stop.abort();
  }

  async #run(tree: string, signal: AbortSignal) {
    const slot = this.#free.pop() ?? ++this.#slots;
    try {
      const store = join(this.#dir, `slot-${slot}`);
      const cwd = join(store, 'files');
      mkdirSync(cwd, { recursive: true });
      const folder = new Folder(cwd, store);
      const { objects } = this.#repo;
      const files = objects.files(tree);
      for (const check of this.#repo.policy.checks) {
        const known = this.result(tree, check);
        if (known?.ok) continue;
        if (known) return;
        // Before every check: the one before may have changed files.
        const problem = this.#prepare(folder, tree, files);
        const r = problem ? { ok: false, detail: `The hub could not prepare the files for this check: ${problem}`, output: '', ms: 0 } : await execute(check, cwd, signal);
        if (signal.aborted) return;
        this.#save(tree, check, { ...r, ok: r.ok ? 1 : 0 });
        if (!r.ok) return;
      }
    } finally {
      this.#free.push(slot);
    }
  }

  /** Puts a snapshot in place. A failure counts as the check's result, or it would be tried again forever. */
  #prepare(folder: Folder, tree: string, files: Map<string, FileRef>): string | undefined {
    try {
      this.#clean(folder);
      folder.checkout(tree, files, (hash) => this.#repo.objects.blob(hash));
      return undefined;
    } catch (error) {
      return (error as Error).message;
    }
  }

  /** Takes back what a check wrote. Ignored files stay: they are installs and caches. */
  #clean(folder: Folder) {
    const { edits } = folder.scan();
    if (Object.keys(edits).length) folder.discard(edits);
  }
}

function execute(check: Check, cwd: string, signal: AbortSignal): Promise<{ ok: boolean; detail: string; output: string; ms: number }> {
  return new Promise((resolve) => {
    const started = Date.now();
    const env: NodeJS.ProcessEnv = { CI: '1' };
    for (const name of ENV) if (process.env[name]) env[name] = process.env[name];
    // Its own process group, so that everything it started can be stopped with it.
    const child = spawn('/bin/sh', ['-c', check.run], { cwd, env, detached: true, stdio: ['ignore', 'pipe', 'pipe'] });
    let output = '';
    let detail = '';
    const add = (data: Buffer) => {
      output += data.toString('utf8');
      if (output.length > KEEP_OUTPUT * 2) output = output.slice(-KEEP_OUTPUT);
    };
    child.stdout.on('data', add);
    child.stderr.on('data', add);
    const kill = () => {
      try {
        process.kill(-child.pid!, 'SIGKILL');
      } catch {
        // Already gone.
      }
    };
    const timer = setTimeout(() => {
      detail = `Stopped after ${check.timeout_s} s, the limit for this check.`;
      kill();
    }, check.timeout_s * 1000);
    signal.addEventListener('abort', kill, { once: true });
    const finish = (ok: boolean, message: string) => {
      clearTimeout(timer);
      signal.removeEventListener('abort', kill);
      // Anything it left running in the background would hold on to the slot.
      kill();
      resolve({ ok, detail: detail || message, output: output.slice(-KEEP_OUTPUT), ms: Date.now() - started });
    };
    child.on('error', (error) => finish(false, `Could not start: ${error.message}`));
    child.on('exit', (code, sig) => {
      // Output can still be in the pipe, but a background process may hold the pipe open forever.
      const end = () => finish(code === 0, code === 0 ? '' : sig ? `Killed by ${sig}.` : `Exit code ${code}.`);
      const wait = setTimeout(end, 300);
      child.on('close', () => {
        clearTimeout(wait);
        end();
      });
    });
  });
}
