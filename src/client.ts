import { existsSync, mkdirSync, openSync, closeSync, readFileSync, renameSync, rmSync, watch, writeFileSync, writeSync, type FSWatcher } from 'node:fs';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fail, KnujiaError } from './errors.ts';
import { Folder, type Edits } from './folder.ts';
import { hashBlob, type FileKind, type FileRef } from './objects.ts';
import { pack, unpack } from './wire.ts';

/** What the hub answers. Commands differ, so fields are read where they are needed. */
export type Reply = Record<string, any>;

const CHUNK = 32 * 1024 * 1024;

/** Talks to a hub about one project, as one agent. */
export class Connection {
  readonly hub: string;
  readonly project: string;
  readonly token: string;
  /** Starts the hub if nothing answers at its address. */
  wake?: () => Promise<void>;
  #files = new Map<string, Map<string, FileRef>>();

  constructor(hub: string, project: string, token: string) {
    this.hub = hub.replace(/\/+$/, '');
    this.project = project;
    this.token = token;
  }

  async post(path: string, body: string | Buffer, signal?: AbortSignal): Promise<Response> {
    const send = () => fetch(`${this.hub}/api/${path}`, {
      method: 'POST', body: body as RequestInit['body'], signal,
      headers: { authorization: `Bearer ${this.token}`, 'content-type': typeof body === 'string' ? 'application/json' : 'application/octet-stream' },
    });
    let res: Response;
    try {
      res = await send().catch(async (error: { cause?: { code?: string } }) => {
        // Only a refused connection is safe to repeat: the hub can't have seen the request.
        if (!this.wake || error.cause?.code !== 'ECONNREFUSED') throw error;
        await this.wake();
        return send();
      });
    } catch (error) {
      if (error instanceof KnujiaError) throw error;
      if (signal?.aborted) throw error;
      fail('hub_down', `The hub at ${this.hub} does not answer.`, { status: 503, next: ['Start it with "knujia serve", then try again. Your files are safe.'] });
    }
    if (res.ok) return res;
    const { error } = (await res.json().catch(() => ({}))) as { error?: { code: string; message: string; next?: string[] } };
    const { code = 'hub_error', message = `The hub answered ${res.status}.`, next, ...data } = error ?? {};
    throw new KnujiaError(code, message, { next, data, status: res.status });
  }

  async call(command: string, args: object = {}, signal?: AbortSignal): Promise<Reply> {
    return (await this.post(`p/${this.project}/${command}`, JSON.stringify(args), signal)).json() as Promise<Reply>;
  }

  /** Sends the contents the hub doesn't have yet. */
  async upload(contents: Map<string, () => Buffer>) {
    if (!contents.size) return;
    const { missing } = await this.call('missing', { hashes: [...contents.keys()] });
    let batch: [string, Buffer][] = [];
    let size = 0;
    const send = async () => {
      if (batch.length) await this.post(`p/${this.project}/blobs`, pack(batch));
      batch = [];
      size = 0;
    };
    for (const hash of missing as string[]) {
      const data = contents.get(hash)!();
      if (size + data.length > CHUNK) await send();
      batch.push([hash, data]);
      size += data.length;
    }
    await send();
  }

  async download(hashes: string[]): Promise<Map<string, Buffer>> {
    const out = new Map<string, Buffer>();
    for (let i = 0; i < hashes.length; i += 2000) {
      const res = await this.post(`p/${this.project}/fetch`, JSON.stringify({ hashes: hashes.slice(i, i + 2000) }));
      for (const [hash, data] of unpack(Buffer.from(await res.arrayBuffer()))) {
        if (hashBlob(data) !== hash) fail('damaged', 'A file arrived damaged.');
        out.set(hash, data);
      }
    }
    return out;
  }

  /** Every file of a snapshot. Snapshots never change, so the last few are kept. */
  async files(tree: string): Promise<Map<string, FileRef>> {
    let files = this.#files.get(tree);
    if (!files) {
      const list = (await this.call('files', { tree })).files as [string, FileKind, string][];
      files = new Map(list.map(([path, kind, hash]) => [path, { kind, hash }]));
      if (this.#files.size > 5) this.#files.clear();
      this.#files.set(tree, files);
    }
    return files;
  }
}

/** Commands that act on the caller's own work, so the hub needs to know which. */
const OWN_WORK = new Set(['plan', 'save', 'sync', 'land', 'undo', 'drop', 'diff']);
/** Commands that let others look at the caller's work, so it is saved first. */
const SHOWS_WORK = new Set(['say', 'plan', 'promise', 'diff', 'undo', 'drop', 'sync', 'land', 'revert']);

/** An agent's directory, connected to its workspace on the hub. */
export class Desk {
  readonly dir: string;
  readonly name: string;
  readonly hub: Connection;
  readonly folder: Folder;
  #store: string;
  #workspace?: string;
  #turn: Promise<unknown> = Promise.resolve();
  #watcher?: FSWatcher;

  constructor(dir: string, name: string, hub: Connection) {
    this.dir = dir;
    this.name = name;
    this.hub = hub;
    this.#store = join(dir, '.knujia');
    mkdirSync(this.#store, { recursive: true });
    this.folder = new Folder(dir, this.#store);
  }

  // --- One at a time ---

  /** Runs `fn` alone on this directory, also with respect to other processes. */
  async #alone<T>(fn: () => Promise<T>): Promise<T> {
    const turn = this.#turn.then(async () => {
      const release = await lock(join(this.#store, 'lock'));
      try {
        this.folder.reload();
        this.#workspace = this.#readState();
        return await fn();
      } finally {
        release();
      }
    });
    this.#turn = turn.catch(() => {});
    return turn;
  }

  #readState(): string | undefined {
    const file = join(this.#store, 'state.json');
    return existsSync(file) ? (JSON.parse(readFileSync(file, 'utf8')) as { workspace?: string }).workspace : undefined;
  }

  #setWorkspace(workspace: string | undefined) {
    this.#workspace = workspace;
    const file = join(this.#store, 'state.json');
    writeFileSync(`${file}.new`, JSON.stringify({ workspace }));
    renameSync(`${file}.new`, file);
  }

  // --- Commands ---

  /** Runs a command for the agent of this directory, moving files both ways as needed. */
  async run(command: string, args: Reply = {}, signal?: AbortSignal): Promise<Reply> {
    if (command === 'start') return this.#alone(() => this.#start(args, signal));
    if (command === 'save') return this.#alone(() => this.#save(args));
    if (!OWN_WORK.has(command) && !SHOWS_WORK.has(command)) return this.hub.call(command, args, signal);
    return this.#alone(async () => {
      if (command === 'land') await this.#adoptEdits(args);
      else if (command === 'sync' && !(await this.#isActive())) return this.#follow();
      const saved = SHOWS_WORK.has(command) && this.#workspace ? await this.#saveQuietly() : {};
      const reply = await this.hub.call(command, { ...args, ...(OWN_WORK.has(command) && !args.ref && { workspace: this.#workspace }) }, signal);
      if (command === 'drop') this.#setWorkspace(undefined);
      // Only these change the directory. A tree in any other reply is just information.
      const moved = ['sync', 'land', 'undo'].includes(command) && reply.tree ? await this.#checkout(reply.tree as string) : {};
      const { tree: _, ...rest } = reply;
      return { ...rest, ...saved, ...moved };
    });
  }

  async #start(args: Reply, signal?: AbortSignal): Promise<Reply> {
    const { edits, skipped } = this.folder.scan();
    let left: { from: string; edits: Edits } | undefined;
    if (Object.keys(edits).length) {
      if (await this.#isActive()) await this.#save({});
      else {
        // Edits made after the last work landed belong to what comes next.
        await this.#upload(edits);
        left = { from: this.folder.tree, edits };
      }
    }
    const reply = await this.hub.call('start', args, signal);
    if (!reply.workspace) return reply;
    let { tree, ...rest } = reply;
    if (left) {
      const carried = await this.hub.call('carry', { workspace: reply.workspace, ...left });
      tree = carried.tree;
      rest = { ...rest, carried_over: Object.keys(left.edits), ...(carried.conflicts && { conflicts: carried.conflicts }) };
    }
    const moved = await this.#checkout(tree as string);
    this.#setWorkspace(reply.workspace as string);
    return { directory: this.dir, ...rest, ...moved, ...(skipped.length && { cannot_store: skipped }) };
  }

  async #isActive(): Promise<boolean> {
    if (!this.#workspace) return false;
    const { state } = await this.hub.call('workspace_state', { workspace: this.#workspace });
    return state === 'active' || state === 'orphaned';
  }

  /** Lets people land edits without having called start. */
  async #adoptEdits(args: Reply) {
    if (await this.#isActive()) return;
    if (Object.keys(this.folder.scan().edits).length) await this.#start({ title: args.summary, spec: args.why });
  }

  /** Without work of its own, a directory simply shows trunk. */
  async #follow(): Promise<Reply> {
    if (Object.keys(this.folder.scan().edits).length) {
      fail('edits_without_task', 'This directory has edits that belong to no task yet.', { next: ['Call start with a title. The edits come along.'] });
    }
    const { tree, change } = await this.hub.call('trunk');
    const { written, removed } = await this.#moveTo(tree as string);
    return { trunk: change, updated: written.length + removed.length };
  }

  async #upload(edits: Edits) {
    const contents = new Map<string, () => Buffer>();
    for (const [path, file] of Object.entries(edits)) if (file) contents.set(file[1], () => this.folder.read(path, file[0]));
    await this.hub.upload(contents);
  }

  async #save(args: Reply): Promise<Reply> {
    for (let attempt = 1; ; attempt++) {
      const { edits, skipped } = this.folder.scan();
      if (args.auto && !Object.keys(edits).length) return {};
      try {
        await this.#upload(edits);
        const { tree, ...reply } = await this.hub.call('save', { ...args, workspace: this.#workspace, parent: this.folder.tree, edits });
        this.folder.saved(tree as string, edits);
        if (reply.workspace !== this.#workspace) this.#setWorkspace(reply.workspace as string);
        return { ...reply, ...(skipped.length && { cannot_store: skipped }) };
      } catch (error) {
        if (!(error instanceof KnujiaError) || attempt === 4) throw error;
        // A file changed between looking at it and sending it. Look again.
        if (error.code === 'missing_object' || error.code === 'ENOENT') continue;
        // The workspace moved on without this directory, as after a crash. Bring both together.
        if (error.code === 'stale_directory' && this.#workspace) {
          const merged = await this.hub.call('carry', { workspace: this.#workspace, from: this.folder.tree, edits });
          await this.#checkout(merged.tree as string);
          continue;
        }
        throw error;
      }
    }
  }

  /** Saves before a command that needs it. Only problems are worth mentioning. */
  async #saveQuietly(): Promise<Reply> {
    if (!Object.keys(this.folder.scan().edits).length || !(await this.#isActive())) return {};
    const { cannot_store } = await this.#save({});
    return cannot_store ? { cannot_store } : {};
  }

  async #moveTo(tree: string) {
    const files = await this.hub.files(tree);
    const contents = await this.hub.download(this.folder.needs(files));
    return this.folder.checkout(tree, files, (hash) => contents.get(hash) ?? fail('missing_object', 'A file is missing on the hub.'));
  }

  async #checkout(tree: string): Promise<Reply> {
    const { backed_up, backup } = await this.#moveTo(tree);
    return backed_up.length ? { backed_up: { files: backed_up, to: backup } } : {};
  }

  // --- Saving by itself ---

  /** Saves shortly after edits stop, so the hub always knows what everyone is doing. */
  watch() {
    if (this.#watcher) return;
    let timer: NodeJS.Timeout | undefined;
    let waiting = 0;
    const save = () => {
      waiting = 0;
      this.#alone(async () => {
        if (await this.#isActive()) await this.#save({ auto: true });
      }).catch(() => {
        // The next save by the agent will report what is wrong.
      });
    };
    this.#watcher = watch(this.dir, { recursive: true }, (_, file) => {
      if (!file || /(^|\/)(\.knujia|\.git|node_modules)(\/|$)/.test(file)) return;
      waiting ||= Date.now();
      clearTimeout(timer);
      // Not in the middle of a burst of writes, but not forever later either.
      timer = setTimeout(save, Date.now() - waiting > 10_000 ? 0 : 1500);
      timer.unref();
    });
    this.#watcher.on('error', () => this.#watcher?.close());
    this.#watcher.unref();
  }

  close() {
    this.#watcher?.close();
  }
}

/** Takes a lock file, waiting for whoever holds it. A dead holder doesn't count. */
async function lock(file: string): Promise<() => void> {
  const deadline = Date.now() + 260_000;
  for (;;) {
    try {
      const fd = openSync(file, 'wx');
      writeSync(fd, String(process.pid));
      closeSync(fd);
      return () => rmSync(file, { force: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
    }
    const holder = Number(existsSync(file) ? readFileSync(file, 'utf8') : 0);
    if (holder && !isAlive(holder)) rmSync(file, { force: true });
    else if (Date.now() > deadline) fail('busy', 'Another process is using this directory.', { next: [`If that is wrong, delete ${file}.`] });
    else await sleep(20);
  }
}

export function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}
