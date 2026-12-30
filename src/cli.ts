import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { userInfo } from 'node:os';
import type { Reply } from './client.ts';
import { Desk } from './client.ts';
import { COMMANDS, type Command } from './commands.ts';
import { fail, KnujiaError } from './errors.ts';
import { GUIDE } from './guide.ts';
import {
  configFile, connect, DEFAULT_HUB, DEFAULT_PORT, ensureHub, findDirectory, hubDir, personToken, Project, rememberHub, saveToken, stopHub, writePrivate,
} from './local.ts';
import { render } from './render.ts';
import { VERSION } from './version.ts';

/** Arguments that can be given without their name, in this order. */
const POSITIONAL: Record<string, string[]> = {
  start: ['title'], land: ['summary'], undo: ['to'], drop: ['note'], revert: ['change'], say: ['to', 'body'], promise: ['path', 'code'],
  save: ['note'], task_add: ['title'], task_update: ['task'], review_next: ['submission'], review: ['submission', 'verdict'],
  show: ['ref', 'path'], diff: ['ref', 'path'], history: ['query'], note: ['title', 'body'],
};

type Parsed = { words: string[]; options: Map<string, string[]> };

function parse(argv: string[]): Parsed {
  const words: string[] = [];
  const options = new Map<string, string[]>();
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (!arg.startsWith('--') || arg === '--') {
      words.push(arg);
      continue;
    }
    const [name, inline] = splitOnce(arg.slice(2), '=');
    const key = name.replaceAll('-', '_');
    const next = argv[i + 1];
    const value = inline ?? (next !== undefined && !next.startsWith('--') ? (i++, next) : 'true');
    options.set(key, [...(options.get(key) ?? []), value]);
  }
  return { words, options };
}

function splitOnce(text: string, at: string): [string, string | undefined] {
  const i = text.indexOf(at);
  return i < 0 ? [text, undefined] : [text.slice(0, i), text.slice(i + 1)];
}

/** Turns command line options into the command's input. */
function readArgs(c: Command, { words, options }: Parsed): Reply {
  const args: Reply = {};
  const names = POSITIONAL[c.name] ?? [];
  words.forEach((word, i) => {
    const name = c.name === 'start' && /^T\d+$/i.test(word) ? 'task' : names[i];
    if (!name) fail('bad_input', `"${word}" is one word too many for ${c.name}. Put longer texts in quotes.`);
    options.set(name, [word]);
  });
  for (const [key, given] of options) {
    if (key === 'as' || key === 'json' || key === 'model') continue;
    const field = c.input[key];
    if (!field) fail('bad_input', `${c.name} has no option --${key}. Options: ${Object.keys(c.input).map((k) => `--${k}`).join(', ') || 'none'}.`);
    const values = given.map((v) => (v === '-' ? readFileSync(0, 'utf8') : v));
    const value = values.at(-1)!;
    if (field.type === 'integer') args[key] = Number(value);
    else if (field.type === 'boolean') args[key] = value !== 'false';
    else if (field.type === 'array' && field.items?.type === 'string') args[key] = values.flatMap((v) => v.split(/,(?![^{]*\})/)).map((v) => v.trim()).filter(Boolean);
    else if (field.type === 'array' || field.type === 'object') {
      try {
        args[key] = JSON.parse(value);
      } catch {
        fail('bad_input', `--${key} must be JSON.`);
      }
    } else args[key] = value;
  }
  return args;
}

/** The session an agent's shell belongs to, if the shell says so. */
const SESSION = ['CLAUDE_CODE_SESSION_ID', 'CODEX_THREAD_ID', 'ANTIGRAVITY_CONVERSATION_ID', 'GEMINI_SESSION_ID'];
const AGENT_SIGNS = ['AI_AGENT', 'CLAUDECODE', 'CODEX_SANDBOX', 'GEMINI_CLI', 'ANTIGRAVITY_AGENT', 'CURSOR_AGENT'];

/** Whose directory a command is for: a named agent's, the session's, or the person's. */
async function whose(as: string | undefined, model: string | undefined): Promise<Desk> {
  const { project, agent } = Project.find(process.cwd());
  if (as || agent) return (await project.agent({ name: as ?? agent, model })).desk;
  const session = SESSION.map((name) => process.env[name]).find(Boolean);
  if (!session) {
    if (AGENT_SIGNS.some((name) => process.env[name])) {
      fail('who_are_you', 'Several agents may work here, so say who you are.', { next: ['Add --as <name> to every command, such as --as neon-1, or run it inside your own directory.'] });
    }
    return project.person();
  }
  const client = process.env.CLAUDE_CODE_SESSION_ID ? 'claude' : process.env.CODEX_THREAD_ID ? 'codex' : 'gemini';
  const { name, desk } = await project.agent({ name: project.sessionAgent(session), model, client });
  project.rememberSession(session, name);
  return desk;
}

const FAILED = new Set(['conflict', 'checks_failed', 'empty']);

async function runCommand(c: Command, parsed: Parsed) {
  const as = parsed.options.get('as')?.at(-1);
  const model = parsed.options.get('model')?.at(-1);
  const args = readArgs(c, parsed);
  const desk = c.human ? Project.find(process.cwd()).project.person() : await whose(as, model);
  const stop = new AbortController();
  process.once('SIGINT', () => stop.abort());
  const reply = await desk.run(c.name, args, stop.signal);
  print(c.name === 'start' && desk.name !== 'you' ? { you: desk.name, ...reply } : reply, parsed);
  if (c.name === 'land' && FAILED.has(String(reply.state))) process.exitCode = 1;
}

const print = (value: unknown, { options }: Parsed) => console.log(options.has('json') ? JSON.stringify(value, null, 2) : render(value));

// --- Setting up ---

const SETUP: Record<string, { help: string; run: (p: Parsed) => Promise<void> | void }> = {
  init: { help: 'Turn this directory into a project. Brings its Git history along.', run: init },
  serve: { help: `Run a hub. --port (${DEFAULT_PORT}), --host (127.0.0.1), --data (${hubDir()})`, run: serve },
  stop: { help: 'Stop the hub on this machine. It starts again when it is needed.', run: async () => console.log(await stopHub() ? 'Stopped.' : 'It was not running.') },
  login: { help: 'Use a hub on another machine: login <hub> <token>', run: login },
  token: { help: 'Print your token for a hub, to log in from another machine.', run: token },
  mcp: { help: 'Serve the commands to an agent as MCP tools.', run: async () => (await import('./mcp.ts')).serveMcp() },
  guide: { help: 'Print what agents need to know.', run: () => console.log(GUIDE) },
};

async function serve({ options }: Parsed) {
  const { Hub } = await import('./hub.ts');
  const get = (key: string, otherwise: string) => options.get(key)?.at(-1) ?? otherwise;
  const port = Number(get('port', String(DEFAULT_PORT)));
  const host = get('host', '127.0.0.1');
  const data = resolve(get('data', hubDir()));
  const hub = new Hub(data);
  const address = `http://${host.includes(':') ? `[${host}]` : host}:${port}`;
  // The person who starts a hub is the first one it trusts.
  if (!personToken(address)) saveToken(address, hub.addToken({ project: null, name: userInfo().username, role: 'human', model: '' }));
  const server = hub.serve();
  server.on('error', (error: NodeJS.ErrnoException) => {
    console.error(error.code === 'EADDRINUSE' ? `Port ${port} is taken. Another hub may be running.` : error.message);
    process.exit(1);
  });
  server.listen(port, host, () => {
    if (data === hubDir()) rememberHub();
    console.log(`Knujia ${VERSION} serves ${hub.dir} at ${address}`);
  });
  const stop = () => {
    server.close(() => {
      hub.close();
      process.exit(0);
    });
    server.closeAllConnections();
  };
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
}

function login({ words }: Parsed) {
  const [hub, secret] = words;
  if (!hub || !secret) fail('bad_input', 'Usage: knujia login <hub> <token>');
  saveToken(hub.replace(/\/+$/, ''), secret);
  console.log(`Saved. "knujia init --hub ${hub}" connects a directory to it.`);
}

function token({ words }: Parsed) {
  const hub = words[0] ?? DEFAULT_HUB;
  console.log(personToken(hub) ?? fail('no_access', `You have no token for ${hub}.`));
}

async function init(parsed: Parsed) {
  const { options } = parsed;
  const dir = process.cwd();
  if (existsSync(configFile(dir))) fail('already_set_up', 'This directory already is a Knujia project.');
  const above = findDirectory(dir);
  if (above) fail('already_set_up', `This directory is part of the project in ${above.dir}.`);
  const hubUrl = (options.get('hub')?.at(-1) ?? DEFAULT_HUB).replace(/\/+$/, '');
  await ensureHub(hubUrl);
  const secret = personToken(hubUrl) ?? fail('no_access', `You have no access to ${hubUrl}.`, { next: ['Run "knujia login <hub> <token>" first.'] });
  const name = options.get('name')?.at(-1) ?? (basename(dir).replace(/[^a-z0-9._-]+/gi, '-').replace(/^[^a-z0-9]+|-+$/gi, '') || 'project');
  const hub = connect(hubUrl, name, secret);
  await hub.post(`projects/${name}`, '{}');

  const { gitHead, importGit } = await import('./git.ts');
  const commit = gitHead(dir);
  let history: Reply = {};
  if (commit) {
    const limit = Number(options.get('depth')?.at(-1) ?? 5000);
    history = await importGit(dir, hub, limit, (done, all) => {
      if (process.stderr.isTTY) process.stderr.write(`\rReading Git history: ${done} of ${all} commits${done === all ? '\n' : ''}`);
    });
    // Git shouldn't see Knujia's files. This doesn't touch the project's own .gitignore.
    const exclude = join(dir, '.git', 'info', 'exclude');
    if (existsSync(join(dir, '.git', 'info')) && !(existsSync(exclude) && readFileSync(exclude, 'utf8').includes('.knujia/'))) appendFileSync(exclude, '\n.knujia/\n');
  }
  writePrivate(configFile(dir), { hub: hubUrl, project: name });
  const desk = new Desk(dir, 'you', hub);
  const { tree } = await hub.call('trunk');
  desk.folder.adopt(tree as string, await hub.files(tree as string));
  // What isn't in Git yet, or everything if there is no Git, is still an edit.
  const loose = Object.keys(desk.folder.scan().edits);
  let first: Reply | undefined;
  if (!commit && loose.length) first = await desk.run('land', { summary: `Import ${name}`, why: 'The project as it was when it moved to Knujia.' });

  const checks = findChecks(dir);
  if (checks.length) await hub.call('policy', { set: { checks } });
  if (!options.has('no_agents')) connectAgents(dir);
  print({
    project: name, hub: hubUrl,
    history: commit ? `${history.imported} commits from Git` : first ? `${loose.length} files` : 'empty',
    left_out: history.skipped?.length ? history.skipped : undefined,
    not_landed_yet: commit && loose.length ? loose.slice(0, 20) : undefined,
    checks: checks.length ? checks.map((c) => c.run) : 'none found. Set them with: knujia policy --set \'{"checks": [{"name": "test", "run": "…"}]}\'',
    next: ['Agents that support MCP find Knujia through .mcp.json. Others can run "knujia guide".'],
  }, parsed);
}

/** Guesses how the project tests itself. */
function findChecks(dir: string): { name: string; run: string }[] {
  const has = (file: string) => existsSync(join(dir, file));
  if (has('package.json')) {
    const { scripts = {}, dependencies, devDependencies } = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8')) as { scripts?: Record<string, string>; dependencies?: object; devDependencies?: object };
    const install = dependencies || devDependencies ? (has('pnpm-lock.yaml') ? 'pnpm install --silent && ' : has('yarn.lock') ? 'yarn install --silent && ' : 'npm install --no-audit --no-fund --silent && ') : '';
    return ['typecheck', 'test'].filter((s) => scripts[s] && !scripts[s].includes('no test specified')).map((s) => ({ name: s, run: `${install}npm run --silent ${s}` }));
  }
  if (has('Cargo.toml')) return [{ name: 'test', run: 'cargo test --quiet' }];
  if (has('go.mod')) return [{ name: 'test', run: 'go test ./...' }];
  if (has('pytest.ini') || has('conftest.py') || has('tests/conftest.py')) return [{ name: 'test', run: 'python3 -m pytest -q' }];
  return [];
}

/** Adds Knujia to the project's MCP servers, next to what is already there. */
function connectAgents(dir: string) {
  const file = join(dir, '.mcp.json');
  const config = existsSync(file) ? (JSON.parse(readFileSync(file, 'utf8')) as { mcpServers?: object }) : {};
  config.mcpServers = { ...config.mcpServers, knujia: { command: 'knujia', args: ['mcp'] } };
  writeFileSync(file, `${JSON.stringify(config, null, 2)}\n`);
}

// --- Entry ---

function help() {
  const width = 13;
  const line = (name: string, text: string) => `  ${name.replaceAll('_', '-').padEnd(width)} ${text}`;
  const first = (text: string) => text.split('. ')[0]!.replace(/\.$/, '');
  console.log([
    `Knujia ${VERSION}: version control and a project hub for AI agents`, '', 'Work:',
    ...COMMANDS.map((c) => line(c.name, first(c.description))), '', 'Setup:',
    ...Object.entries(SETUP).map(([name, s]) => line(name, s.help)), '',
    '"knujia help <command>" shows its options. --json prints JSON. --as <name> picks the agent.',
  ].join('\n'));
}

function helpFor(c: Command) {
  const names = POSITIONAL[c.name] ?? [];
  console.log([
    `knujia ${c.name}${names.map((n) => ` [${n}]`).join('')}`, '', c.description, '',
    ...Object.entries(c.input).map(([key, f]) => `  --${key.padEnd(12)} ${f.description ?? ''}${f.enum ? ` One of: ${f.enum.join(', ')}.` : ''}${f.type === 'array' && f.items?.type === 'object' ? ' (JSON)' : ''}${c.required?.includes(key) ? ' Required.' : ''}`),
  ].join('\n'));
}

export async function main(argv: string[]) {
  mkdirSync(hubDir(), { recursive: true, mode: 0o700 });
  const [name = 'help', ...rest] = argv;
  const wanted = (name === 'help' ? rest[0] ?? '' : name).replaceAll('-', '_');
  const command = COMMANDS.find((c) => c.name === wanted);
  const parsed = parse(rest);
  try {
    if (name === '--version') console.log(VERSION);
    else if (command && (name === 'help' || parsed.options.has('help'))) helpFor(command);
    else if (command) await runCommand(command, parsed);
    else if (name === 'help' || name === '--help') help();
    else if (SETUP[name]) await SETUP[name].run(parsed);
    else fail('unknown_command', `There is no command "${name}".`, { next: ['Run "knujia help".'] });
  } catch (error) {
    if (!(error instanceof KnujiaError)) throw error;
    if (parsed.options.has('json')) console.log(JSON.stringify({ error: error.toJSON() }, null, 2));
    else console.error(render({ error: error.message, ...error.toJSON(), message: undefined }));
    process.exitCode = 1;
  }
}
