import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { world, type Player } from './world.ts';

const code = Array.from({ length: 30 }, (_, i) => `line ${i}\n`).join('');

async function until<T>(what: string, check: () => T | undefined | false): Promise<T> {
  for (let i = 0; i < 300; i++) {
    const found = check();
    if (found) return found;
    await sleep(50);
  }
  throw new Error(`Never happened: ${what}`);
}

const watching = (p: Player) => {
  p.desk.watch();
  after(() => p.desk.close());
};

test('edits are saved by themselves, and both sides hear of a collision', async () => {
  const { agent, repo } = await world({ 'a.txt': code });
  const [ann, ben] = [await agent('ann'), await agent('ben')];
  await ann.do('start', { title: 'Anns' });
  await ben.do('start', { title: 'Bens' });
  for (const p of [ann, ben]) watching(p);
  ann.edit('a.txt', 'line 5', 'five by ann');
  ben.edit('a.txt', 'line 5', 'five by ben');
  const messages = () => repo.db.all<{ target: string; body: string }>('SELECT target, body FROM messages');
  await until('a warning for each', () => messages().length >= 2);
  assert.deepEqual(messages().map((m) => m.target).sort(), ['ann', 'ben']);
  // Neither has called anything since start. The warning comes with whatever they call next.
  assert.match((await ann.do('status')).new_messages[0].body, /same lines as.* ben|ben is changing the same lines/);
  assert.match((await ben.do('status')).new_messages[0].body, /same lines as.* ann|ann is changing the same lines/);
  await sleep(300);
  assert.equal(messages().length, 2, 'and only once');
});

test('edits that collide with trunk are reported to whoever makes them', async () => {
  const { agent, repo } = await world({ 'a.txt': code });
  const [ann, ben] = [await agent('ann'), await agent('ben')];
  await ann.do('start', { title: 'Anns' });
  await ben.do('start', { title: 'Bens' });
  ann.edit('a.txt', 'line 5', 'five by ann');
  await ann.land('Five');
  watching(ben);
  ben.edit('a.txt', 'line 5', 'five by ben');
  const m = await until('a warning', () => repo.db.get<{ body: string }>(`SELECT body FROM messages WHERE target = 'ben'`));
  assert.match(m.body, /collide with what landed on trunk, in a\.txt/);
});

test('without a task, nothing is saved', async () => {
  const { agent, repo } = await world({ 'a.txt': code });
  const ann = await agent('ann');
  watching(ann);
  ann.write('b.txt', 'b');
  await sleep(2500);
  assert.equal(repo.db.get<{ n: number }>('SELECT count(*) AS n FROM workspaces WHERE agent = ?', 'ann')!.n, 0);
});
