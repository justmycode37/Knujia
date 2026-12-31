import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after } from 'node:test';
import { Connection, Desk, type Reply } from '../src/client.ts';
import { KnujiaError } from '../src/errors.ts';
import { Hub } from '../src/hub.ts';
import type { Policy } from '../src/policy.ts';

export const tempDir = (name: string) => {
  const dir = mkdtempSync(join(tmpdir(), `knujia-${name}-`));
  after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
};

/** An agent at its desk, with short ways to read and write files. */
export class Player {
  readonly desk: Desk;
  readonly name: string;
  constructor(name: string, desk: Desk) {
    this.name = name;
    this.desk = desk;
  }
  do = (command: string, args: Reply = {}, signal?: AbortSignal) => this.desk.run(command, args, signal);
  write(path: string, text: string) {
    mkdirSync(dirname(join(this.desk.dir, path)), { recursive: true });
    writeFileSync(join(this.desk.dir, path), text);
  }
  read = (path: string) => readFileSync(join(this.desk.dir, path), 'utf8');
  edit = (path: string, from: string, to: string) => this.write(path, this.read(path).replace(from, to));
  land = (summary: string, more: Reply = {}) => this.do('land', { summary, why: `because of ${summary}`, ...more });
}

/** A hub with one project, reachable over HTTP, and agents with directories of their own. */
export async function world(files: Record<string, string> = {}, policy: Partial<Policy> = {}) {
  const dir = tempDir('world');
  const hub = new Hub(join(dir, 'hub'));
  const server = hub.serve();
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  after(() => {
    server.close();
    server.closeAllConnections();
    hub.close();
  });
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const { repo } = hub.create('p');
  const boss = new Player('boss', new Desk(join(dir, 'boss'), 'boss', new Connection(url, 'p', hub.addToken({ project: null, name: 'boss', role: 'human', model: '' }))));
  if (Object.keys(files).length) {
    for (const [path, text] of Object.entries(files)) boss.write(path, text);
    await boss.land('Begin');
  }
  if (Object.keys(policy).length) await boss.do('policy', { set: policy });
  const agent = async (name: string, model = `model-of-${name}`) => {
    const joined = await boss.desk.hub.call('join', { name, model });
    return new Player(name, new Desk(join(dir, name), name, new Connection(url, 'p', joined.token as string)));
  };
  /** Everything on trunk. */
  const trunk = () => Object.fromEntries([...repo.objects.files(repo.head().tree)].map(([path, f]) => [path, repo.objects.blob(f.hash).toString()]));
  return { dir, hub, url, repo, boss, agent, trunk };
}

/** The error a call fails with. */
export async function refusal(call: Promise<unknown>): Promise<KnujiaError> {
  try {
    await call;
  } catch (error) {
    if (error instanceof KnujiaError) return error;
    throw error;
  }
  throw new Error('This should have been refused.');
}
