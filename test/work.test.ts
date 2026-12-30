import assert from 'node:assert/strict';
import { cpSync, existsSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { describe, test } from 'node:test';
import { sweep } from '../src/work.ts';
import { refusal, world } from './world.ts';

const code = 'one\ntwo\nthree\nfour\nfive\nsix\nseven\n';

describe('one agent', () => {
  test('starts, edits, lands, and trunk has it', async () => {
    const { boss, agent, trunk } = await world({ 'a.txt': code });
    await boss.do('task_add', { title: 'Change two', spec: 'Make it TWO.' });
    const a = await agent('ann');
    const begun = await a.do('start');
    assert.equal(begun.task.title, 'Change two');
    assert.equal(begun.directory, a.desk.dir);
    a.edit('a.txt', 'two', 'TWO');
    const landed = await a.land('Two is loud now');
    assert.match(landed.landed, /^C\d+$/);
    assert.equal(landed.task, 'T2 is done.');
    assert.equal(trunk()['a.txt'], code.replace('two', 'TWO'));
    assert.equal((await a.do('start')).workspace, undefined);
  });

  test('undo goes back and forward again without losing anything', async () => {
    const { agent } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.do('save', { note: 'first' });
    a.edit('a.txt', 'two', '2');
    a.write('new.txt', 'n');
    const back = await a.do('undo');
    assert.equal(a.read('a.txt'), code.replace('one', '1'));
    assert.ok(!existsSync(join(a.desk.dir, 'new.txt')));
    const newest = back.checkpoints[0].checkpoint;
    await a.do('undo', { to: newest });
    assert.equal(a.read('a.txt'), code.replace('one', '1').replace('two', '2'));
    assert.equal(a.read('new.txt'), 'n');
  });

  test('undo after an undo goes to the state before, not to what was undone', async () => {
    const { agent } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    for (const wrong of ['wrong', 'wrong again']) {
      a.edit('a.txt', 'one', wrong);
      await a.do('save');
      await a.do('undo');
      assert.equal(a.read('a.txt'), code);
    }
  });

  test('edits made after landing move into the next task', async () => {
    const { agent, trunk } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.land('x');
    a.edit('a.txt', 'seven', '7');
    assert.equal((await refusal(a.do('save'))).code, 'workspace_closed');
    const next = await a.do('start', { title: 'y' });
    assert.deepEqual(next.carried_over, ['a.txt']);
    await a.land('y');
    assert.equal(trunk()['a.txt'], code.replace('one', '1').replace('seven', '7'));
  });

  test('landing without start makes a task from the summary', async () => {
    const { agent, trunk } = await world({ 'a.txt': code });
    const a = await agent('ann');
    a.write('b.txt', 'b\n');
    assert.ok((await a.land('Add b')).landed);
    assert.deepEqual(Object.keys(trunk()), ['a.txt', 'b.txt']);
  });

  test('a task can land in parts', async () => {
    const { agent, repo } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    assert.equal((await a.land('part 1', { closes: false })).task, 'T2 stays open.');
    a.edit('a.txt', 'two', '2');
    assert.equal((await a.land('part 2')).task, 'T2 is done.');
    assert.equal(repo.task(2).state, 'done');
  });

  test('nothing to land is said, not landed', async () => {
    const { agent } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    assert.equal((await refusal(a.land('x'))).code, 'nothing_to_land');
  });

  test('a directory that fell behind after a crash catches up without losing edits', async () => {
    const { agent, dir, trunk } = await world({ 'a.txt': code, 'b.txt': 'b\n' });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.do('save');
    const store = join(a.desk.dir, '.knujia');
    cpSync(store, join(dir, 'copy'), { recursive: true });
    a.edit('a.txt', 'two', '2');
    await a.do('save');
    await b.do('start', { title: 'y' });
    b.write('b.txt', 'B\n');
    await b.land('y');
    await a.do('sync');
    // As if the process had died before writing any of this down, or the merged files.
    rmSync(store, { recursive: true });
    cpSync(join(dir, 'copy'), store, { recursive: true });
    a.write('b.txt', 'b\n');
    a.edit('a.txt', 'six', '6');
    await a.do('save');
    await a.land('x');
    assert.deepEqual(trunk(), { 'a.txt': code.replace('one', '1').replace('two', '2').replace('six', '6'), 'b.txt': 'B\n' });
  });
});

describe('several agents', () => {
  test('work in one file merges, and both hear about each other', async () => {
    const { agent, trunk } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x', paths: ['a.txt'] });
    const begun = await b.do('start', { title: 'y', paths: ['a.txt'] });
    assert.equal(begun.nearby[0].agent, 'ann');
    a.edit('a.txt', 'one', '1');
    b.edit('a.txt', 'seven', '7');
    await a.do('save');
    const saved = await b.do('save');
    assert.deepEqual(saved.others_in_your_files[0].same_files, ['a.txt']);
    assert.equal(saved.others_in_your_files[0].will_conflict, undefined);
    await a.land('x');
    const landed = await b.land('y');
    assert.deepEqual(landed.also_merged, ['a.txt']);
    assert.equal(trunk()['a.txt'], code.replace('one', '1').replace('seven', '7'));
  });

  test('a collision is seen before anyone lands, by both sides, once', async () => {
    const { agent } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    await b.do('start', { title: 'y' });
    a.edit('a.txt', 'four', 'ann');
    await a.do('save');
    b.edit('a.txt', 'four', 'ben');
    const saved = await b.do('save');
    assert.deepEqual(saved.others_in_your_files[0].will_conflict, ['a.txt (line 4)']);
    const { messages } = await a.do('inbox');
    assert.equal(messages.length, 1);
    assert.match(messages[0].body, /ben is changing the same lines as you in a\.txt/);
    b.edit('a.txt', 'ben', 'ben!');
    await b.do('save');
    assert.equal((await a.do('inbox')).messages.length, 0);
  });

  test('a conflict puts both versions and the reasons in front of the second one', async () => {
    const { agent, trunk } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    await b.do('start', { title: 'y' });
    a.edit('a.txt', 'four', 'ann');
    b.edit('a.txt', 'four', 'ben');
    await a.land('x', { why: 'Ann was here first', rejected: 'letting Ben win' });
    const stuck = await b.land('y');
    assert.equal(stuck.state, 'conflict');
    const [conflict] = stuck.conflicts;
    assert.equal(conflict.trunk_side[0].why, 'Ann was here first');
    assert.equal(conflict.trunk_side[0].rejected, 'letting Ben win');
    assert.deepEqual(conflict.regions, [{ line: 4, before: 'four\n', yours: 'ben\n', trunk: 'ann\n' }]);
    assert.match(b.read('a.txt'), /<<<<<<< yours: ben, T3 y\nben\n\|\|\|\|\|\|\| before\nfour\n=======\nann\n>>>>>>> trunk: C3 by ann, x\n/);
    assert.equal((await refusal(b.land('y'))).code, 'unresolved_conflicts');
    b.write('a.txt', code.replace('four', 'ann and ben'));
    assert.ok((await b.land('y')).landed);
    assert.equal(trunk()['a.txt'], code.replace('four', 'ann and ben'));
  });

  test('landing warns those whose unlanded edits it hits', async () => {
    const { agent } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'four', 'ann');
    await a.do('save');
    await b.do('start', { title: 'y' });
    b.edit('a.txt', 'four', 'ben');
    await b.land('y');
    const { messages } = await a.do('inbox');
    assert.match(messages.at(-1).body, /C3 by ben landed \(y\) and changes the same lines as you: a\.txt \(line 4\)\. Call sync/);
  });

  test('two agents never get the same task, however fast they ask', async () => {
    const { boss, agent } = await world({ 'a.txt': code });
    await boss.do('task_add', { tasks: Array.from({ length: 6 }, (_, i) => ({ title: `t${i}` })) });
    const crowd = await Promise.all(Array.from({ length: 8 }, (_, i) => agent(`agent-${i}`)));
    const got = (await Promise.all(crowd.map((p) => p.do('start')))).map((r) => r.task?.id).filter(Boolean);
    assert.equal(got.length, 6);
    assert.equal(new Set(got).size, 6);
  });

  test('tasks wait for what they need, and waiting agents wake up', async () => {
    const { boss, agent } = await world({ 'a.txt': code });
    await boss.do('task_add', { tasks: [{ key: 'api', title: 'API' }, { title: 'UI', needs: ['api'] }] });
    const [a, b] = [await agent('ann'), await agent('ben')];
    assert.equal((await a.do('start')).task.title, 'API');
    const idle = await b.do('start');
    assert.equal(idle.waiting[0].title, 'UI');
    const waiting = b.do('start', { wait_s: 20 });
    a.write('api.txt', 'api');
    const landed = await a.land('The API', { why: 'UI needs it' });
    assert.deepEqual(landed.unblocked, ['T3 UI']);
    const begun = await waiting;
    assert.equal(begun.task.title, 'UI');
    assert.equal(begun.task.builds_on[0].why, 'UI needs it');
    assert.equal(b.read('api.txt'), 'api');
  });

  test('someone who goes silent is replaced, and their work is handed on', async () => {
    const { agent, repo, trunk } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.do('save', { note: 'two is next' });
    repo.db.run(`UPDATE presence SET seen = 0 WHERE agent = 'ann'`);
    sweep(repo);
    const begun = await b.do('start');
    assert.deepEqual(begun.handoff, { from: 'ann', note: 'two is next', files: ['a.txt'], tip: 'Their work is in your directory. See it with diff.' });
    b.edit('a.txt', 'two', '2');
    await b.land('x');
    assert.equal(trunk()['a.txt'], code.replace('one', '1').replace('two', '2'));
    a.edit('a.txt', 'three', '3');
    const late = await refusal(a.do('save'));
    assert.match(late.message, /ben took over T2/);
  });

  test('whoever returns before anyone took over just goes on', async () => {
    const { agent, repo } = await world({ 'a.txt': code });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.do('save');
    repo.db.run(`UPDATE presence SET seen = 0`);
    sweep(repo);
    assert.equal(repo.task(2).state, 'open');
    a.edit('a.txt', 'two', '2');
    assert.ok((await a.land('x')).landed);
  });

  test('an area can be kept free for one agent', async () => {
    const { agent } = await world({ 'src/a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    await a.do('plan', { paths: ['src'], text: 'rename everything', exclusive: true });
    await b.do('start', { title: 'y' });
    b.edit('src/a.txt', 'one', '1');
    const refused = await refusal(b.land('y'));
    assert.equal(refused.code, 'area_taken');
    assert.equal((await refusal(b.do('plan', { paths: ['src/a.txt'], text: 'just one line' }))).code, 'area_taken');
    a.edit('src/a.txt', 'seven', '7');
    await a.land('x');
    assert.ok((await b.land('y')).landed);
  });

  test('plans reach the agents they concern', async () => {
    const { agent } = await world({ 'src/a.txt': code });
    const [a, b, c] = [await agent('ann'), await agent('ben'), await agent('cem')];
    await a.do('start', { title: 'x', paths: ['src'] });
    await b.do('start', { title: 'y', paths: ['src/a.txt'] });
    await c.do('start', { title: 'z', paths: ['docs'] });
    const planned = await b.do('plan', { paths: ['src/a.txt'], text: 'Split parse() in two' });
    assert.equal(planned.nearby[0].agent, 'ann');
    assert.match((await a.do('inbox')).messages[0].body, /Split parse\(\) in two/);
    assert.equal((await c.do('inbox')).messages.length, 0);
  });
});
