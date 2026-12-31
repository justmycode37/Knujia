import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { after, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { writePrivate } from '../src/local.ts';
import { BIN } from './shell.ts';
import { tempDir, world } from './world.ts';

type Answer = { result?: any; error?: { code: number; message: string } };

/** An MCP client connected to the real server process, in a project of its own. */
async function connect(files: Record<string, string> = { 'a.txt': 'a\n' }, client = 'claude-code') {
  const w = await world(files);
  const home = tempDir('home');
  const dir = join(w.dir, 'project');
  mkdirSync(dir);
  writePrivate(join(dir, '.knujia', 'config.json'), { hub: w.url, project: 'p' });
  writePrivate(join(home, 'credentials.json'), { [w.url]: w.boss.desk.hub.token });
  const session = () => {
    const child = spawn(process.execPath, [BIN, 'mcp'], { cwd: dir, env: { PATH: process.env.PATH, HOME: home, KNUJIA_HOME: home, NODE_COMPILE_CACHE: join(home, 'cache') }, stdio: ['pipe', 'pipe', 'inherit'] });
    after(() => child.kill());
    const waiting = new Map<number, (a: Answer) => void>();
    createInterface({ input: child.stdout }).on('line', (line) => {
      const m = JSON.parse(line) as Answer & { id: number };
      waiting.get(m.id)?.(m);
    });
    let last = 0;
    const send = (m: object) => child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...m })}\n`);
    const ask = (method: string, params: object = {}) => {
      const id = ++last;
      send({ id, method, params });
      return Object.assign(new Promise<Answer>((resolve) => waiting.set(id, resolve)), { id });
    };
    const tool = async (name: string, args: object = {}, _meta?: object): Promise<{ text: string; isError?: boolean }> => {
      const { result, error } = await ask('tools/call', { name, arguments: args, _meta });
      assert.equal(error, undefined);
      return { text: result.content[0].text as string, isError: result.isError as boolean | undefined };
    };
    return { child, send, ask, tool, hello: ask('initialize', { protocolVersion: '2025-06-18', clientInfo: { name: client } }) };
  };
  return { ...w, project: dir, session };
}

const directory = (text: string) => /^directory: (.*)$/m.exec(text)![1]!;

test('introduces itself within the limits clients set', async () => {
  const { hello, ask } = (await connect()).session();
  const { result } = await hello;
  assert.equal(result.protocolVersion, '2025-06-18');
  assert.ok(result.instructions.length < 4096, 'clients cut instructions off after this');
  const { tools } = (await ask('tools/list')).result as { tools: { name: string; description: string; inputSchema: { type: string; properties: object }; annotations: { readOnlyHint: boolean } }[] };
  assert.equal(tools.length, 20);
  assert.ok(!tools.some((t) => ['policy', 'carry', 'import'].includes(t.name)), 'people-only and internal commands stay hidden');
  for (const t of tools) {
    assert.ok(t.description.length > 20 && t.description.length < 1024, t.name);
    assert.ok('as' in t.inputSchema.properties && !('workspace' in t.inputSchema.properties), t.name);
  }
  assert.ok(tools.find((t) => t.name === 'status')!.annotations.readOnlyHint);
  assert.deepEqual((await ask('ping')).result, {});
  assert.equal((await ask('nonsense')).error?.code, -32601);
});

test('an agent works from start to landing', async () => {
  const { session, trunk } = await connect();
  const { tool } = session();
  const begun = await tool('start', { title: 'Change a', model: 'claude-opus-5-6' });
  assert.match(begun.text, /^you: opus-1$/m);
  writeFileSync(join(directory(begun.text), 'a.txt'), 'A\n');
  const landed = await tool('land', { summary: 'A is big', why: 'Small was hard to see.' });
  assert.match(landed.text, /^landed: C3$/m);
  assert.equal(trunk()['a.txt'], 'A\n');
});

test('agents that share one connection keep apart by name', async () => {
  const { session, trunk } = await connect({ 'a.txt': 'a\n', 'b.txt': 'b\n' });
  const { tool } = session();
  const main = await tool('start', { title: 'Lead' });
  assert.match(main.text, /^you: claude-1$/m);
  const [x, y] = await Promise.all([tool('start', { title: 'X', as: 'opus-x' }), tool('start', { title: 'Y', as: 'opus-y' })]);
  assert.notEqual(directory(x.text), directory(y.text));
  writeFileSync(join(directory(x.text), 'a.txt'), 'x\n');
  writeFileSync(join(directory(y.text), 'b.txt'), 'y\n');
  const done = await Promise.all([tool('land', { summary: 'X', why: 'x', as: 'opus-x' }), tool('land', { summary: 'Y', why: 'y', as: 'opus-y' })]);
  for (const d of done) assert.match(d.text, /^landed: C/m);
  assert.deepEqual(trunk(), { 'a.txt': 'x\n', 'b.txt': 'y\n' });
  // Whoever forgets the name is told about it, because it would end up in someone else's work.
  assert.match((await tool('start')).text, /another agent uses this connection too/);
});

test('threads of Codex are told apart by themselves, and come back after a restart', async () => {
  const { session } = await connect({ 'a.txt': 'a\n' }, 'codex-mcp-client');
  const meta = (thread_id: string) => ({ 'x-codex-turn-metadata': { thread_id, model: 'gpt-6.3-astra' } });
  const first = session();
  const one = await first.tool('start', { title: 'One' }, meta('t1'));
  const two = await first.tool('start', { title: 'Two' }, meta('t2'));
  assert.match(one.text, /^you: astra-1$/m);
  assert.match(two.text, /^you: astra-2$/m);
  first.child.kill();
  const back = await session().tool('start', {}, meta('t2'));
  assert.match(back.text, /^you: astra-2$/m);
  assert.match(back.text, /^resumed: true$/m);
});

test('errors say what to do, and waiting can be cancelled', async () => {
  const { session, agent } = await connect();
  const { tool, ask, send } = session();
  const early = await tool('land', { summary: 'x', why: 'y' });
  assert.ok(early.isError);
  assert.match(early.text, /no work in progress/);
  assert.match(early.text, /Call start/);
  const wrong = await tool('say', { to: 'nobody', body: 'hi' });
  assert.match(wrong.text, /Nobody here is called "nobody"/);
  let answered = false;
  const waiting = ask('tools/call', { name: 'inbox', arguments: { wait_s: 50 } });
  void waiting.then(() => (answered = true));
  await sleep(300);
  send({ method: 'notifications/cancelled', params: { requestId: waiting.id } });
  const ben = await agent('ben');
  await ben.do('say', { to: 'claude-1', body: 'Still there?' });
  // The cancelled call must not have swallowed the message.
  assert.match((await tool('status')).text, /Still there\?/);
  assert.ok(!answered);
});

test('messages arrive with whatever is called next', async () => {
  const { session, agent } = await connect();
  const { tool } = session();
  await tool('start', { title: 'Mine', as: 'opus-1' });
  const ben = await agent('ben');
  await ben.do('say', { to: 'opus-1', body: 'Which port do you use?', kind: 'question' });
  const next = await tool('status', { as: 'opus-1' });
  assert.match(next.text, /new messages:\n- id: M\d+\n {2}from: ben/);
  assert.match(next.text, /Which port do you use\?/);
  assert.doesNotMatch((await tool('status', { as: 'opus-1' })).text, /Which port/);
});

test('an agent finds installed packages in its directory', async () => {
  const { session, project } = await connect();
  mkdirSync(join(project, 'node_modules', 'left-pad'), { recursive: true });
  writeFileSync(join(project, 'node_modules', 'left-pad', 'index.js'), 'module.exports = 1;\n');
  const desk = directory((await session().tool('start', { title: 'x' })).text);
  assert.equal(readFileSync(join(desk, 'node_modules/left-pad/index.js'), 'utf8'), 'module.exports = 1;\n');
});
