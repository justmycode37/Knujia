import { execFile, spawn } from 'node:child_process';
import { existsSync, mkdirSync, openSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve, sep } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { Connection, Desk, isAlive } from './client.ts';
import { fail } from './errors.ts';

/*
 * What lies on this machine:
 *   ~/.knujia/hub/                    the hub's data, and hub.pid while it runs
 *   ~/.knujia/credentials.json       a person's token for each hub
 *   <project>/.knujia/config.json    which hub and project the directory belongs to
 *   <project>/.knujia/agents/<name>/ a directory for each agent, with a config of its own
 */

export const DEFAULT_PORT = 7420;
export const DEFAULT_HUB = `http://127.0.0.1:${DEFAULT_PORT}`;
export const home = () => process.env.KNUJIA_HOME ?? join(homedir(), '.knujia');
export const hubDir = () => join(home(), 'hub');

export type Config = { hub: string; project: string; agent?: string; token?: string };

const readJson = <T>(file: string): T | undefined => (existsSync(file) ? (JSON.parse(readFileSync(file, 'utf8')) as T) : undefined);

export function writePrivate(file: string, value: unknown) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });
}

// --- Credentials ---

const credentialsFile = () => join(home(), 'credentials.json');

export const personToken = (hub: string): string | undefined => readJson<Record<string, string>>(credentialsFile())?.[hub];

export function saveToken(hub: string, token: string) {
  writePrivate(credentialsFile(), { ...readJson<Record<string, string>>(credentialsFile()), [hub]: token });
}

// --- The hub on this machine ---

export async function hubVersion(hub: string): Promise<string | undefined> {
  try {
    const res = await fetch(`${hub}/api`, { signal: AbortSignal.timeout(2000) });
    return ((await res.json()) as { knujia?: string }).knujia;
  } catch {
    return undefined;
  }
}

const isLocal = (hub: string) => ['127.0.0.1', 'localhost', '[::1]'].includes(new URL(hub).hostname);

/** A connection that starts the hub if it is one on this machine and isn't running. */
export function connect(hub: string, project: string, token: string): Connection {
  const connection = new Connection(hub, project, token);
  if (isLocal(hub)) connection.wake = () => ensureHub(hub);
  return connection;
}

export async function ensureHub(hub: string) {
  if (await hubVersion(hub)) return;
  if (!isLocal(hub)) fail('hub_down', `The hub at ${hub} does not answer.`, { status: 503 });
  mkdirSync(hubDir(), { recursive: true, mode: 0o700 });
  const log = openSync(join(hubDir(), 'hub.log'), 'a');
  const bin = fileURLToPath(new URL('../bin/knujia', import.meta.url));
  spawn(process.execPath, [bin, 'serve', '--port', new URL(hub).port || '80'], { detached: true, stdio: ['ignore', log, log], cwd: hubDir() }).unref();
  for (let i = 0; i < 100; i++) {
    await sleep(50);
    if (await hubVersion(hub)) return;
  }
  fail('hub_down', 'The local hub did not start.', { status: 503, next: [`See ${join(hubDir(), 'hub.log')}.`] });
}

const pidFile = () => join(hubDir(), 'hub.pid');

export const rememberHub = () => writeFileSync(pidFile(), String(process.pid));

/** Stops the hub on this machine. Landings that were running go on when it starts again. */
export async function stopHub(): Promise<boolean> {
  const pid = Number(existsSync(pidFile()) && readFileSync(pidFile(), 'utf8'));
  if (!pid || !isAlive(pid)) return false;
  process.kill(pid, 'SIGTERM');
  for (let i = 0; i < 100 && isAlive(pid); i++) await sleep(50);
  return true;
}

// --- Directories ---

export const configFile = (dir: string) => join(dir, '.knujia', 'config.json');

/** The nearest directory that belongs to a project, looking upwards. */
export function findDirectory(from: string): { dir: string; config: Config } | undefined {
  for (let dir = resolve(from); ; dir = dirname(dir)) {
    const config = readJson<Config>(configFile(dir));
    if (config) return { dir, config };
    if (dirname(dir) === dir) return undefined;
  }
}

/** A project's main directory, with the agents' directories below it. */
export class Project {
  readonly dir: string;
  readonly config: Config;
  #desks = new Map<string, Desk>();

  constructor(dir: string, config: Config) {
    this.dir = dir;
    this.config = config;
  }

  /** Finds the project a directory belongs to, and the agent if it is an agent's directory. */
  static find(from: string): { project: Project; agent?: string } {
    const found = findDirectory(from);
    if (!found) {
      fail('no_project', `${from} is not part of a Knujia project.`, { next: ['Run "knujia init" in the project\'s main directory.'] });
    }
    const { dir, config } = found;
    if (!config.agent) return { project: new Project(dir, config) };
    const main = dir.split(`${sep}.knujia${sep}agents${sep}`)[0]!;
    const mainConfig = main === dir ? undefined : readJson<Config>(configFile(main));
    const project = new Project(mainConfig ? main : dir, mainConfig ?? config);
    project.#desks.set(config.agent, new Desk(dir, config.agent, connect(config.hub, config.project, config.token!)));
    return { project, agent: config.agent };
  }

  /** The project as a person sees it, in the main directory. */
  person(): Desk {
    const token = personToken(this.config.hub);
    if (!token) fail('no_access', `You have no access to ${this.config.hub}.`, { status: 401, next: ['Run "knujia login <hub> <token>".'] });
    return new Desk(this.dir, 'you', connect(this.config.hub, this.config.project, token));
  }

  /** The directory of an agent. Lets a new agent in, under a free name if none is given. */
  async agent(a: { name?: string; model?: string; client?: string }): Promise<{ name: string; desk: Desk }> {
    if (a.name && this.#desks.has(a.name)) return { name: a.name, desk: this.#desks.get(a.name)! };
    const place = (name: string) => join(this.dir, '.knujia', 'agents', name);
    let config = a.name ? readJson<Config>(configFile(place(a.name))) : undefined;
    if (!config) {
      const token = personToken(this.config.hub);
      if (!token) fail('no_access', `No access to ${this.config.hub}.`, { status: 401, next: ['Ask the person to run "knujia init" or "knujia login".'] });
      const { hub, project } = this.config;
      const joined = await connect(hub, project, token).call('join', a);
      config = { hub, project, agent: joined.agent as string, token: joined.token as string };
      writePrivate(configFile(place(config.agent!)), config);
      await bringInstalled(this.dir, place(config.agent!));
    }
    const name = config.agent!;
    const desk = new Desk(place(name), name, connect(config.hub, config.project, config.token!));
    this.#desks.set(name, desk);
    return { name, desk };
  }

  // --- Which agent a session is ---

  get #sessionsFile() {
    return join(this.dir, '.knujia', 'sessions.json');
  }

  /** Sessions outlive processes: a resumed session is still the same agent. */
  sessionAgent(session: string): string | undefined {
    return readJson<Record<string, string>>(this.#sessionsFile)?.[session];
  }

  rememberSession(session: string, agent: string) {
    writePrivate(this.#sessionsFile, { ...readJson<Record<string, string>>(this.#sessionsFile), [session]: agent });
  }

  close() {
    for (const desk of this.#desks.values()) desk.close();
  }
}

const run = promisify(execFile);

/**
 * Gives a new directory the installed packages of the main one, so an agent can run things at
 * once. On APFS and Btrfs the copies share their disk space.
 */
async function bringInstalled(from: string, to: string) {
  const find = (dir: string, depth: number): string[] => readdirSync(join(from, dir), { withFileTypes: true }).flatMap((e) => {
    if (!e.isDirectory() || e.name.startsWith('.')) return [];
    const path = dir ? join(dir, e.name) : e.name;
    return e.name === 'node_modules' || (e.name === 'target' && !dir) ? [path] : depth ? find(path, depth - 1) : [];
  });
  const copy = process.platform === 'darwin' ? ['-cRp'] : ['-R', '--reflink=auto'];
  // Without it, everything copied here would count as the agent's own files.
  await run('cp', [join(from, '.gitignore'), to]).catch(() => {});
  await Promise.all(find('', 3).slice(0, 50).map(async (path) => {
    mkdirSync(dirname(join(to, path)), { recursive: true });
    // Only a head start. Whoever needs the packages can still install them.
    await run('cp', [...copy, join(from, path), join(to, path)]).catch(() => {});
  }));
}
