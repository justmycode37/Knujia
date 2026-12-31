import assert from 'node:assert/strict';
import { describe, test } from 'node:test';
import { hashChange } from '../src/repo.ts';
import { refusal, tempDir, world } from './world.ts';

const code = 'one\ntwo\nthree\nfour\nfive\nsix\nseven\n';
const check = (run: string) => ({ checks: [{ name: 'test', run, timeout_s: 60 }] });

describe('checks', () => {
  test('run on the merged result, so work that only breaks together is caught', async () => {
    const files = { 'lib.sh': 'greet() { echo hi; }\n', 'main.sh': '. ./lib.sh\ngreet\n' };
    const { agent, trunk } = await world(files, check('sh -e main.sh && ([ ! -f extra.sh ] || sh -e extra.sh)'));
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'Rename greet' });
    await b.do('start', { title: 'Greet more' });
    a.write('lib.sh', 'welcome() { echo hi; }\n');
    a.write('main.sh', '. ./lib.sh\nwelcome\n');
    b.write('extra.sh', '. ./lib.sh\ngreet\n');
    assert.ok((await a.land('Rename greet to welcome')).landed);
    const stuck = await b.land('Greet more');
    assert.equal(stuck.state, 'checks_failed');
    assert.match(stuck.message, /failed with your work merged into trunk/);
    assert.match(stuck.check.output, /greet: (command )?not found/);
    assert.match(stuck.on_trunk, /passes on trunk/);
    assert.deepEqual(stuck.merged_with, ['C3 by ann: Rename greet to welcome']);
    assert.ok(!('extra.sh' in trunk()));
    await b.do('sync');
    b.edit('extra.sh', 'greet', 'welcome');
    assert.ok((await b.land('Greet more')).landed);
  });

  test('a failure that trunk has too is not blamed on the author', async () => {
    const { boss, agent } = await world({ 'a.txt': code });
    await boss.do('policy', { set: check('exit 3') });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const failed = await a.land('x');
    assert.match(failed.on_trunk, /fails on trunk too/);
    assert.equal(failed.check.detail, 'Exit code 3.');
  });

  test('landing again runs a flaky check again', async () => {
    const flag = `${tempDir('flag')}/flag`;
    const { agent } = await world({ 'a.txt': code }, check(`[ -f ${flag} ] || { touch ${flag}; exit 1; }`));
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    assert.equal((await a.land('x')).state, 'checks_failed');
    assert.ok((await a.land('x')).landed);
  });

  test('a check that hangs is stopped, with everything it started', async () => {
    const { agent } = await world({ 'a.txt': code }, { checks: [{ name: 'slow', run: 'sleep 60 & sleep 60', timeout_s: 1 }] });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const failed = await a.land('x');
    assert.match(failed.check.detail, /Stopped after 1 s/);
  });

  test('checks see exactly what would land, and cannot leave anything behind', async () => {
    const run = '[ ! -f junk ] && [ ! -f a.txt.bak ] && grep -q seven a.txt && echo x > junk && cp a.txt a.txt.bak && echo broken > a.txt';
    const { agent, trunk } = await world({ 'a.txt': code }, { checks: [{ name: 'one', run, timeout_s: 9 }, { name: 'two', run: `${run} && true`, timeout_s: 9 }] });
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    assert.ok((await a.land('x')).landed);
    await a.do('start', { title: 'y' });
    a.edit('a.txt', 'two', '2');
    assert.ok((await a.land('y')).landed);
    assert.deepEqual(trunk(), { 'a.txt': code.replace('one', '1').replace('two', '2') });
  });

  test('the hub keeps its own environment to itself', async () => {
    process.env.HUB_SECRET = 'sesame';
    const { agent } = await world({ 'a.txt': code }, check('[ -z "$HUB_SECRET" ] && [ -n "$PATH" ]'));
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    assert.ok((await a.land('x')).landed);
  });
});

describe('the queue', () => {
  test('checks later work ahead of time and still lands in order', async () => {
    const { agent, trunk, repo } = await world({ 'a.txt': code }, { ...check('sleep 0.7'), parallel_checks: 4 });
    const crew = await Promise.all(['ann', 'ben', 'cem', 'dee'].map((n) => agent(n)));
    for (const [i, p] of crew.entries()) {
      await p.do('start', { title: `t${i}` });
      p.write(`f${i}.txt`, `${i}\n`);
      await p.do('save');
    }
    const started = Date.now();
    const landed = await Promise.all(crew.map((p, i) => p.land(`t${i}`)));
    const took = Date.now() - started;
    assert.ok(landed.every((l) => l.landed));
    // One after the other would take 2.8 s for the checks alone.
    assert.ok(took < 2300, `${took} ms`);
    assert.equal(Object.keys(trunk()).length, 5);
    assert.equal(repo.db.get<{ n: number }>('SELECT count(*) AS n FROM check_runs')!.n, 4);
  });

  test('one that fails does not take the others down', async () => {
    const { agent, trunk } = await world({ 'a.txt': code }, { ...check('sleep 0.3; [ ! -f bad ]'), parallel_checks: 3 });
    const crew = await Promise.all(['ann', 'ben', 'cem'].map((n) => agent(n)));
    for (const [i, p] of crew.entries()) {
      await p.do('start', { title: `t${i}` });
      p.write(i === 0 ? 'bad' : `f${i}`, 'x\n');
      await p.do('save');
    }
    const [first, ...rest] = await Promise.all(crew.map((p, i) => p.land(`t${i}`)));
    assert.equal(first!.state, 'checks_failed');
    assert.ok(rest.every((l) => l.landed));
    assert.deepEqual(Object.keys(trunk()).sort(), ['a.txt', 'f1', 'f2']);
  });

  test('nobody has to wait: the outcome arrives as a message', async () => {
    const { agent } = await world({ 'a.txt': code }, check('sleep 0.4; ! grep -q bad a.txt'));
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const pending = await a.land('x', { wait_s: 0 });
    assert.equal(pending.state, 'checking');
    const next = await a.do('start', { title: 'y' });
    assert.equal(a.read('a.txt'), code, 'the next task begins from trunk');
    const { messages } = await a.do('inbox', { wait_s: 10 });
    assert.match(messages[0].body, /S2 landed as C3: x/);
    a.edit('a.txt', 'seven', 'bad');
    await a.land('y', { wait_s: 0 });
    await a.do('start', { title: 'z' });
    const bad = (await a.do('inbox', { wait_s: 10 })).messages[0];
    assert.equal(bad.kind, 'blocker');
    const back = await a.do('start', { task: next.task.id });
    assert.equal(back.resumed, true);
    assert.equal(back.last_landing.state, 'checks_failed');
    assert.match(a.read('a.txt'), /bad/);
  });

  test('edits made while landing are kept for the next landing', async () => {
    const { agent, trunk } = await world({ 'a.txt': code }, check('sleep 0.4'));
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.land('x', { wait_s: 0 });
    a.edit('a.txt', 'seven', '7');
    await a.do('save');
    await a.do('inbox', { wait_s: 10 });
    assert.equal(trunk()['a.txt'], code.replace('one', '1'));
    assert.ok((await a.land('x, the rest')).landed);
    assert.equal(trunk()['a.txt'], code.replace('one', '1').replace('seven', '7'));
  });

  test('landing again replaces what was in line before', async () => {
    const { agent, trunk, repo } = await world({ 'a.txt': code }, check('sleep 0.3'));
    const a = await agent('ann');
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    await a.land('x', { wait_s: 0 });
    a.edit('a.txt', 'two', '2');
    assert.ok((await a.land('x')).landed);
    assert.equal(repo.submission(2).state, 'superseded');
    assert.equal(trunk()['a.txt'], code.replace('one', '1').replace('two', '2'));
  });

  test('two additions in one place are both kept when checks can vouch for it', async () => {
    const list = '- apples\n- bread\n';
    for (const checked of [true, false]) {
      const { agent, trunk } = await world({ 'list.md': list }, checked ? check('true') : {});
      const [a, b] = [await agent('ann'), await agent('ben')];
      await a.do('start', { title: 'x' });
      await b.do('start', { title: 'y' });
      a.write('list.md', `${list}- cheese\n`);
      b.write('list.md', `${list}- dates\n`);
      await a.land('x');
      const second = await b.land('y');
      if (checked) {
        assert.deepEqual(second.kept_both, ['list.md:3']);
        assert.equal(trunk()['list.md'], `${list}- cheese\n- dates\n`);
      } else assert.equal(second.state, 'conflict');
    }
  });
});

describe('reviews', () => {
  const rules = { approvals: 1, reviewers: 'other_model' as const };

  test('someone else on another model has to approve', async () => {
    const { agent, trunk } = await world({ 'a.txt': code }, rules);
    const a = await agent('ann', 'opus');
    const twin = await agent('twin', 'opus');
    const b = await agent('ben', 'neon');
    await a.do('start', { title: 'x', spec: 'Make it 1.' });
    a.edit('a.txt', 'one', '1');
    const waiting = await a.land('One is a number now');
    assert.equal(waiting.state, 'awaiting_review');
    assert.match(waiting.message, /ben, boss could review it/);
    assert.equal((await a.do('review_next')).submission, null);
    assert.equal((await twin.do('review_next')).submission, null);
    assert.equal((await refusal(a.do('review', { submission: waiting.submission, verdict: 'approve' }))).code, 'cannot_review');
    const job = await b.do('review_next');
    assert.equal(job.task.spec, 'Make it 1.');
    assert.match(job.diff, /-one\n\+1\n/);
    await b.do('review', { submission: job.submission, verdict: 'approve' });
    assert.match((await a.do('inbox', { wait_s: 5 })).messages[0].body, /landed as C3/);
    assert.equal(trunk()['a.txt'], code.replace('one', '1'));
  });

  test('findings go to the author, and the second round shows only what is new', async () => {
    const { agent } = await world({ 'a.txt': code }, rules);
    const [a, b] = [await agent('ann', 'opus'), await agent('ben', 'neon')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', 'wrong');
    const first = await a.land('x');
    await b.do('review_next');
    await b.do('review', { submission: first.submission, verdict: 'request_changes', findings: [{ path: 'a.txt', line: 1, body: 'Should be 1.' }] });
    const [message] = (await a.do('inbox')).messages;
    assert.match(message.body, /a\.txt:1: Should be 1\./);
    a.edit('a.txt', 'wrong', '1');
    await a.land('x');
    const again = await b.do('review_next');
    assert.equal(again.your_last_review.verdict, 'request_changes');
    assert.match(again.changed_since_then.diff, /-wrong\n\+1\n/);
  });

  test('reviewers do not see each other\'s verdict first', async () => {
    const { agent } = await world({ 'a.txt': code }, { approvals: 2 });
    const [a, b, c] = [await agent('ann'), await agent('ben'), await agent('cem')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const { submission } = await a.land('x');
    await b.do('review', { submission, verdict: 'approve', body: 'Looks right.' });
    assert.match((await c.do('review_next')).reviews.hidden, /1 other review/);
    const after = await c.do('review', { submission, verdict: 'comment', body: 'Hm.' });
    assert.equal(after.reviews.length, 2);
  });

  test('approved work is merged and checked again before it lands', async () => {
    const { agent } = await world({ 'a.txt': code }, { ...rules, ...check('! (grep -q 1 a.txt && grep -q 7 a.txt)') });
    const [a, b] = [await agent('ann', 'opus'), await agent('ben', 'neon')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const mine = await a.land('x');
    await b.do('start', { title: 'y' });
    b.edit('a.txt', 'seven', '7');
    const yours = await b.land('y');
    await a.do('review', { submission: yours.submission, verdict: 'approve' });
    await b.do('review', { submission: mine.submission, verdict: 'approve' });
    const news = (await a.do('inbox', { wait_s: 10 })).messages.at(-1).body;
    assert.match(news, /did not land\. The check "test" failed with your work merged into trunk/);
  });
});

describe('taking things back', () => {
  test('a revert keeps what came after and opens the task again', async () => {
    const { agent, trunk, repo } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'x' });
    a.edit('a.txt', 'one', '1');
    const { landed } = await a.land('x');
    await b.do('start', { title: 'y' });
    b.edit('a.txt', 'seven', '7');
    await b.land('y');
    const back = await b.do('revert', { change: landed, why: 'It broke counting.' });
    assert.ok(back.landed);
    assert.equal(trunk()['a.txt'], code.replace('seven', '7'));
    assert.equal(repo.task(2).state, 'open');
    assert.match((await a.do('inbox')).messages.at(-1).body, /C3 was reverted in C5, so T2 is open again\. It broke counting\./);
  });

  test('a revert that would undo later work is refused', async () => {
    const { agent } = await world({ 'a.txt': code });
    const a = await agent('ann');
    for (const [from, to] of [['one', '1'], ['1', 'uno']] as const) {
      await a.do('start', { title: to });
      a.edit('a.txt', from, to);
      await a.land(to);
    }
    const refused = await refusal(a.do('revert', { change: 'C3', why: 'no' }));
    assert.equal(refused.code, 'revert_conflict');
    assert.deepEqual(refused.data.later_changes, ['C4']);
  });
});

describe('promises', () => {
  test('others can build on them, and the hub holds the author to them', async () => {
    const { agent } = await world({ 'a.txt': code });
    const [a, b] = [await agent('ann'), await agent('ben')];
    await a.do('start', { title: 'API' });
    const made = await a.do('promise', { path: 'api.ts', code: 'export function find(id: string): Item | null', note: 'null if unknown', to: ['ben'] });
    const heard = (await b.do('inbox')).messages[0].body;
    assert.match(heard, /build against this now: api\.ts will have `export function find\(id: string\): Item \| null`\. null if unknown/);
    const seen = await b.do('start', { title: 'UI' });
    assert.equal(seen.promises[0].state, 'not on trunk yet');
    a.write('api.ts', 'export function find(id: number) {}\n');
    const broken = await refusal(a.land('API'));
    assert.equal(broken.code, 'promise_broken');
    assert.match(broken.next[1]!, /so ben will know/);
    a.write('api.ts', 'export function find(\n  id: string,\n): Item | null { return null; }\n');
    assert.equal((await refusal(a.land('API'))).code, 'promise_broken', 'a comma more is a different text');
    await a.do('promise', { replaces: made.promise, code: 'export function find(id: string,): Item | null' });
    assert.match((await b.do('inbox')).messages[0].body, /P1 changed/);
    assert.ok((await a.land('API')).landed);
    assert.match((await b.do('inbox')).messages[0].body, /P2 is on trunk now \(C3\)/);
  });
});

test('history is a chain that shows any tampering', async () => {
  const { agent, repo } = await world({ 'a.txt': code });
  const a = await agent('ann');
  for (const n of ['one', 'two', 'three']) {
    await a.do('start', { title: n });
    a.edit('a.txt', n, n.toUpperCase());
    await a.land(n);
  }
  const verify = () => {
    let parent = '';
    for (const c of repo.db.all<Parameters<typeof hashChange>[1] & { hash: string }>('SELECT * FROM changes ORDER BY id')) {
      if (hashChange(parent, c) !== c.hash) return false;
      parent = c.hash;
    }
    return true;
  };
  assert.ok(verify());
  repo.db.run(`UPDATE changes SET why = 'something else' WHERE id = 3`);
  assert.ok(!verify());
});
