import { createHash, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { join } from 'node:path';
import { Checks } from './checks.ts';
import { checkArgs, findCommand, type CommandName } from './commands.ts';
import { Db } from './db.ts';
import { fail, KnujiaError } from './errors.ts';
import { HANDLERS } from './handlers.ts';
import { Landing } from './landing.ts';
import { viewAgents } from './look.ts';
import { isHash } from './objects.ts';
import { Repo, type Agent, type MessageRow } from './repo.ts';
import { HUB, markRead, unread, unreadRows, viewMessage } from './talk.ts';
import { VERSION } from './version.ts';
import { pack, unpack } from './wire.ts';
import { sweep } from './work.ts';

type Project = { repo: Repo; landing: Landing };
type Token = { project: string | null; name: string; role: Agent['role']; model: string };

const NAME = /^[a-z0-9][a-z0-9._-]{0,39}$/i;
const TAKEN = new Set([HUB, 'all', 'human', 'trunk', 'you']);
const hashToken = (token: string) => createHash('sha256').update(token).digest('hex');

/** Holds projects and serves them to agents. */
export class Hub {
  readonly dir: string;
  #db: Db;
  #projects = new Map<string, Project>();
  #sweeper: NodeJS.Timeout;
  #closed = false;

  constructor(dir: string) {
    this.dir = dir;
    mkdirSync(join(dir, 'projects'), { recursive: true, mode: 0o700 });
    this.#db = new Db(join(dir, 'hub.db'), `
      CREATE TABLE IF NOT EXISTS tokens (
        hash TEXT PRIMARY KEY, project TEXT, name TEXT NOT NULL, role TEXT NOT NULL, model TEXT NOT NULL, at INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS logins (hash TEXT PRIMARY KEY, token TEXT NOT NULL, expires INTEGER NOT NULL);`);
    // Open what exists now, so landings that a restart interrupted go on.
    for (const name of this.projects()) this.project(name);
    this.#sweeper = setInterval(() => {
      for (const { repo } of this.#projects.values()) sweep(repo);
    }, 30_000);
    this.#sweeper.unref();
  }

  projects(): string[] {
    return readdirSync(join(this.dir, 'projects')).filter((f) => f.endsWith('.db')).map((f) => f.slice(0, -3)).sort();
  }

  project(name: string): Project {
    const open = this.#projects.get(name);
    if (open) return open;
    const file = join(this.dir, 'projects', `${name}.db`);
    if (!NAME.test(name) || !existsSync(file)) fail('no_project', `This hub has no project "${name}".`, { status: 404 });
    return this.#open(name, file);
  }

  create(name: string): Project {
    if (!NAME.test(name)) fail('bad_name', 'A project name can use letters, digits, dots, dashes and underscores.');
    if (this.projects().some((p) => p.toLowerCase() === name.toLowerCase())) fail('name_taken', `There already is a project "${name}".`, { status: 409 });
    return this.#open(name, join(this.dir, 'projects', `${name}.db`));
  }

  #open(name: string, file: string): Project {
    const repo = new Repo(name, file);
    const project = { repo, landing: new Landing(repo, new Checks(repo, join(this.dir, 'slots', name))) };
    this.#projects.set(name, project);
    return project;
  }

  // --- Who may do what ---

  /** Creates a token. Only its hash is stored. */
  addToken(t: Token): string {
    const token = `kn_${randomBytes(24).toString('base64url')}`;
    this.#db.run('INSERT INTO tokens VALUES (?, ?, ?, ?, ?, ?)', hashToken(token), t.project, t.name, t.role, t.model, Date.now());
    return token;
  }

  #whoIs(token: string | undefined): Token {
    const row = token && this.#db.get<Token>('SELECT project, name, role, model FROM tokens WHERE hash = ?', hashToken(token));
    return row || fail('no_access', 'The hub does not know this token.', { status: 401, next: ['Run "knujia init" in the project\'s main directory again.'] });
  }

  /** Registers an agent, or lets one that exists come back under its name. */
  join(project: string, by: Token, a: { name?: string; model?: string; client?: string }) {
    if (by.role !== 'human') fail('no_access', 'Only a person\'s token can let agents in.', { status: 403 });
    const { repo } = this.project(project);
    const taken = (name: string) => !!this.#db.get('SELECT 1 FROM tokens WHERE project = ? AND lower(name) = lower(?)', project, name);
    let name = a.name?.trim().replace(/^@/, '');
    if (name && (!NAME.test(name) || TAKEN.has(name.toLowerCase()) || /^[TWSCMNPK]\d+$/i.test(name))) {
      fail('bad_name', `"${name}" can't be a name. Use letters, digits and dashes, such as opus-2.`);
    }
    if (!name) {
      const stem = nickname(a.model ?? '') ?? nickname(a.client ?? '') ?? 'agent';
      for (let n = 1; !name || taken(name); n++) name = `${stem}-${n}`;
    }
    const model = a.model ?? repo.db.get<{ model: string }>('SELECT model FROM presence WHERE agent = ?', name)?.model ?? '';
    const token = this.addToken({ project, name, role: 'agent', model });
    repo.touch({ name, role: 'agent', model });
    repo.event('joined', name, '', model);
    return { agent: name, model, token };
  }

  // --- Commands ---

  async call(project: string, who: Token, name: string, args: unknown, signal?: AbortSignal): Promise<unknown> {
    if (who.project && who.project !== project) fail('no_access', `This token is for ${who.project}.`, { status: 403 });
    const { repo, landing } = this.project(project);
    const command = findCommand(name);
    if (command.human && who.role !== 'human') {
      fail('people_only', `Only a person can use ${name}.`, { status: 403, next: ['Ask for the change with say to="human".'] });
    }
    const input = checkArgs(command, args);
    if (typeof input.wait_s === 'number') input.wait_s = Math.min(input.wait_s, 240);
    const agent: Agent = { name: who.name, role: who.role, model: who.model };
    repo.touch(agent);
    const result = await HANDLERS[name as CommandName]({ repo, agent, signal }, input, landing) as Record<string, unknown>;
    const quiet = who.role === 'human' || input.auto || command.internal || name === 'inbox' || signal?.aborted;
    return quiet ? result : { ...result, ...mail(repo, agent.name) };
  }

  /** What the web page shows. */
  board(project: string) {
    const { repo } = this.project(project);
    return { project, agents: viewAgents(repo) };
  }

  // --- HTTP ---

  serve(): Server {
    return createServer((req, res) => {
      this.#handle(req, res).catch((error: unknown) => {
        const known = error instanceof KnujiaError;
        // Whoever was still waiting when the hub closed finds the database gone. That is no fault.
        if (!known && !this.#closed) console.error(error);
        if (res.headersSent) return void res.end();
        reply(res, known ? error.status : 500, { error: known ? error.toJSON() : { code: 'internal', message: 'The hub failed. Its log has the details.' } });
      });
    });
  }

  async #handle(req: IncomingMessage, res: ServerResponse) {
    const url = new URL(req.url ?? '/', 'http://hub');
    const parts = url.pathname.split('/').filter(Boolean).map(decodeURIComponent);
    if (req.method === 'GET' && url.pathname === '/api') return reply(res, 200, { knujia: VERSION });
    if (parts[0] !== 'api' || req.method !== 'POST') return reply(res, 404, { error: { code: 'not_found', message: 'Nothing here.' } });

    const who = this.#whoIs(/^Bearer (\S+)$/.exec(req.headers.authorization ?? '')?.[1]);
    const [, scope, name, action] = parts;
    if (scope === 'projects') {
      if (who.role !== 'human') fail('no_access', 'Only a person can manage projects.', { status: 403 });
      if (!name) return reply(res, 200, { projects: this.projects() });
      this.create(name);
      return reply(res, 200, { created: name });
    }
    if (scope !== 'p' || !name || !action) fail('not_found', 'Nothing here.', { status: 404 });
    const { repo } = this.project(name);
    if (who.project && who.project !== name) fail('no_access', `This token is for ${who.project}.`, { status: 403 });

    if (action === 'blobs') {
      let stored = 0;
      for (const data of unpack(await body(req, 512 * 1024 * 1024)).values()) {
        repo.objects.putBlob(data);
        stored++;
      }
      return reply(res, 200, { stored });
    }
    const input = JSON.parse((await body(req, 64 * 1024 * 1024)).toString('utf8') || '{}') as Record<string, unknown>;
    if (action === 'join') return reply(res, 200, this.join(name, who, input));
    if (action === 'missing') return reply(res, 200, { missing: hashes(input.hashes).filter((h) => !repo.objects.hasBlob(h)) });
    if (action === 'fetch') {
      res.writeHead(200, { 'content-type': 'application/octet-stream' });
      return void res.end(pack(hashes(input.hashes).map((h) => [h, repo.objects.blob(h)])));
    }
    if (action === 'files') {
      if (!isHash(input.tree)) fail('bad_input', 'tree must be a hash.');
      return reply(res, 200, { files: [...repo.objects.files(input.tree)].map(([path, f]) => [path, f.kind, f.hash]) });
    }
    // Stops waiting for a caller that hung up.
    const gone = new AbortController();
    res.on('close', () => gone.abort());
    reply(res, 200, await this.call(name, who, action, input, gone.signal));
  }

  close() {
    this.#closed = true;
    clearInterval(this.#sweeper);
    for (const { repo } of this.#projects.values()) repo.close();
    this.#db.close();
  }
}

/** New messages ride along with every reply, because agents can't be interrupted. */
function mail(repo: Repo, agent: string) {
  const rows: MessageRow[] = unreadRows(repo, agent, 10);
  if (!rows.length) return {};
  markRead(repo, agent, rows.map((m) => m.id));
  const more = unread(repo, agent).unread;
  return { new_messages: rows.map(viewMessage), ...(more && { more_messages: more }) };
}

/** "claude-opus-5-6" becomes "opus", "gpt-6.3-astra" becomes "astra", "codex-mcp-client" becomes "codex". */
export function nickname(model: string): string | undefined {
  const words = model.toLowerCase().split(/[^a-z]+/).filter((w) => w.length > 2 && !['mcp', 'client', 'code', 'cli', 'preview', 'latest', 'high', 'low', 'medium', 'xhigh', 'max'].includes(w));
  const names = words.filter((w) => !['claude', 'gemini', 'gpt', 'openai', 'anthropic', 'google', 'models'].includes(w));
  return names.at(-1) ?? words[0];
}

function hashes(value: unknown): string[] {
  if (!Array.isArray(value) || !value.every(isHash)) fail('bad_input', 'hashes must be a list of hashes.');
  return value;
}

function reply(res: ServerResponse, status: number, value: unknown) {
  const json = JSON.stringify(value);
  res.writeHead(status, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(json) });
  res.end(json);
}

async function body(req: IncomingMessage, limit: number): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req as AsyncIterable<Buffer>) {
    size += chunk.length;
    if (size > limit) fail('too_large', 'The request is too large.', { status: 413 });
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}
