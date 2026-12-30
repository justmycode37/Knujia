import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, renameSync } from 'node:fs';
import { test } from 'node:test';
import { Connection } from '../src/client.ts';
import { refusal, world } from './world.ts';

const code = 'one\ntwo\nthree\n';

test('a question gets its answer while the asker waits', async () => {
  const { agent } = await world({ 'a.txt': code });
  const [a, b] = [await agent('ann'), await agent('ben')];
  const asked = a.do('say', { to: 'ben', body: 'Which port?', kind: 'question', wait_s: 20 });
  const { messages } = await b.do('inbox', { wait_s: 20 });
  assert.equal(messages[0].body, 'Which port?');
  await b.do('say', { reply_to: messages[0].id, body: '7420' });
  const { reply } = await asked;
  assert.equal(reply.body, '7420');
  assert.equal((await a.do('inbox')).messages.length, 0, 'the answer is not delivered twice');
});

test('messages ride along with any reply, once', async () => {
  const { agent } = await world({ 'a.txt': code });
  const [a, b] = [await agent('ann'), await agent('ben')];
  await a.do('say', { to: 'ben', body: 'hi' });
  assert.equal((await b.do('status')).new_messages[0].body, 'hi');
  assert.equal((await b.do('status')).new_messages, undefined);
});

test('messages can go to a task, to a path, or to everyone', async () => {
  const { boss, agent } = await world({ 'src/a.txt': code, 'src/b.txt': code });
  const [a, b, c] = [await agent('ann'), await agent('ben'), await agent('cem')];
  await a.do('start', { title: 'x' });
  a.edit('src/a.txt', 'one', '1');
  await a.do('save');
  const to = async (target: string) => (await c.do('say', { to: target, body: 'hello' })).delivered_to ?? [];
  assert.deepEqual(await to('T2'), ['ann']);
  assert.deepEqual((await to('src/a.txt')).sort(), ['ann', 'boss']);
  assert.deepEqual(await to('src/b.txt'), ['boss']);
  assert.deepEqual((await to('all')).sort(), ['ann', 'ben', 'boss']);
  assert.deepEqual(await to('human'), ['boss']);
  assert.equal((await refusal(c.do('say', { to: 'zoe', body: 'hi' }))).code, 'unknown_recipient');
  await boss.do('task_add', { title: 'later' });
  assert.match((await b.do('say', { to: 'T3', body: 'mind the gap' })).note ?? '', /Nobody is on this task|^$/);
});

test('a message to a task waits there for whoever takes it', async () => {
  const { boss, agent } = await world({ 'a.txt': code });
  await boss.do('task_add', { title: 'x' });
  const [a, b] = [await agent('ann'), await agent('ben')];
  await a.do('say', { to: 'T2', body: 'The parser is lazy.' });
  assert.equal((await b.do('start', { task: 'T2' })).task.messages[0].body, 'The parser is lazy.');
});

test('notes reach whoever works in the same place', async () => {
  const { agent } = await world({ 'src/a.txt': code, 'docs/b.txt': code });
  const [a, b] = [await agent('ann'), await agent('ben')];
  await a.do('note', { title: 'a.txt is generated', body: 'Edit the template.', paths: ['src/a.txt'] });
  await a.do('note', { title: 'Tabs, not spaces', body: 'Everywhere.' });
  assert.deepEqual((await b.do('start', { title: 'x', paths: ['src'] })).notes.map((n: { title: string }) => n.title), ['a.txt is generated', 'Tabs, not spaces']);
  await a.do('note', { title: 'a.txt is by hand now', body: 'The template is gone.', replaces: 'N1' });
  await b.do('drop', { discard: true });
  assert.deepEqual((await b.do('start', { title: 'y', paths: ['src'] })).notes.map((n: { title: string }) => n.title), ['a.txt is by hand now', 'Tabs, not spaces']);
});

test('lines keep their story when the file moves', async () => {
  const body = Array.from({ length: 12 }, (_, i) => `const v${i} = ${i};\n`).join('');
  const { agent, boss } = await world({ 'a.ts': body });
  const a = await agent('ann');
  await a.do('start', { title: 'x' });
  a.edit('a.ts', 'v5 = 5;', 'v5 = 55;');
  await a.land('Five is 55', { why: 'Five was too small' });
  await boss.do('sync');
  mkdirSync(`${boss.desk.dir}/lib`);
  renameSync(`${boss.desk.dir}/a.ts`, `${boss.desk.dir}/lib/b.ts`);
  boss.write('lib/b.ts', `// header\n${boss.read('lib/b.ts')}`);
  await boss.land('Move to lib');
  const { changes: found } = await a.do('history', { query: 'move LIB' });
  assert.equal(found[0].summary, 'Move to lib');
  const { changes } = await a.do('history', { path: 'lib/b.ts', lines: '7' });
  assert.deepEqual(changes.map((c: { summary: string }) => c.summary), ['Five is 55', 'Begin']);
  assert.equal(changes[0].why, 'Five was too small');
  assert.equal(changes[0].was, 'const v5 = 5;\n');
  assert.equal(changes[0].path, 'a.ts');
});

test('agents cannot loosen the rules, act for others, or reach another project', async () => {
  const { agent, hub, boss } = await world({ 'a.txt': code });
  const a = await agent('ann');
  hub.create('other');
  assert.equal((await refusal(a.do('policy', { set: { checks: [] } }))).code, 'people_only');
  assert.equal((await refusal(a.desk.hub.call('import', { changes: [] }))).code, 'people_only');
  assert.equal((await refusal(a.desk.hub.call('join', { name: 'mole' }))).code, 'no_access');
  assert.equal((await refusal(a.desk.hub.post('projects/mine', '{}'))).code, 'no_access');
  const elsewhere = (token: string) => new Connection(a.desk.hub.hub, 'other', token);
  assert.equal((await refusal(elsewhere(a.desk.hub.token).call('status'))).code, 'no_access');
  assert.equal((await refusal(elsewhere(a.desk.hub.token).call('missing', { hashes: [] }))).code, 'no_access');
  assert.equal((await refusal(elsewhere('kn_wrong').call('status'))).code, 'no_access');
  await elsewhere(boss.desk.hub.token).call('status');
  const b = await agent('ben');
  const mine = await a.do('start', { title: 'x' });
  assert.equal((await refusal(b.desk.hub.call('drop', { workspace: mine.workspace }))).code, 'not_yours');
});

test('paths that lead out of the directory never get in', async () => {
  const { agent } = await world({ 'a.txt': code });
  const a = await agent('ann');
  const { workspace } = await a.do('start', { title: 'x' });
  const { tree } = await a.desk.hub.call('workspace_state', { workspace });
  const hash = createHash('sha256').update('x').digest('hex');
  await a.desk.hub.upload(new Map([[hash, () => Buffer.from('x')]]));
  for (const path of ['../evil', '/etc/evil', 'a/../../evil', '.git/hooks/pre-commit', '.knujia/config.json']) {
    const refused = await refusal(a.desk.hub.call('save', { workspace, parent: tree, edits: { [path]: ['f', hash] } }));
    assert.equal(refused.code, 'bad_path', path);
  }
  assert.equal((await refusal(a.desk.hub.call('save', { workspace, parent: tree, edits: { ok: ['f', 'f'.repeat(64)] } }))).code, 'missing_object');
});

test('bad input is explained, not guessed at', async () => {
  const { agent } = await world({ 'a.txt': code });
  const a = await agent('ann');
  assert.match((await refusal(a.do('say', { to: 'x' }))).message, /"body" is missing/);
  assert.match((await refusal(a.do('start', { titel: 'x' }))).message, /There is no field "titel"\. Fields: task, title/);
  assert.match((await refusal(a.do('task_add', { tasks: [{ title: 'a', needs: 'T1' }] }))).message, /tasks\[0\]\.needs must be a list/);
  assert.match((await refusal(a.do('task_add', { tasks: [{ key: 'a', title: 'a', needs: ['b'] }, { key: 'b', title: 'b', needs: ['a'] }] }))).message, /waiting for itself/);
});
