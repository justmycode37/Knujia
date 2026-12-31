import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { KnujiaError } from '../src/errors.ts';
import { hasMarkers } from '../src/merge.ts';
import { random, type Random } from './helpers.ts';
import { world, type Player } from './world.ts';

/** Every file in a directory, except Knujia's own. */
function onDisk(dir: string): Record<string, string> {
  const out: Record<string, string> = {};
  const walk = (at: string) => {
    for (const name of readdirSync(join(dir, at))) {
      if (name === '.knujia') continue;
      const path = at ? `${at}/${name}` : name;
      if (statSync(join(dir, path)).isDirectory()) walk(path);
      else out[path] = readFileSync(join(dir, path), 'utf8');
    }
  };
  walk('');
  return out;
}

const FILES = ['a.txt', 'b.txt', 'src/c.txt', 'src/d/e.txt'];

/** Keeps both sides of every conflict, as a careful agent would. */
function resolve(p: Player) {
  for (const [path, text] of Object.entries(onDisk(p.desk.dir))) {
    if (!hasMarkers(text)) continue;
    let part = '';
    p.write(path, text.split('\n').filter((line) => {
      if (/^<{7} yours: /.test(line)) part = 'yours';
      else if (/^\|{7} before$/.test(line)) part = 'before';
      else if (part && line === '=======') part = 'trunk';
      else if (/^>{7} trunk: /.test(line)) part = '';
      else return part !== 'before';
      return false;
    }).join('\n'));
  }
}

/** Agents only ever add lines that nobody else writes, so every landed line must stay on trunk. */
async function simulate(seed: number, checked: boolean) {
  const start = Array.from({ length: 12 }, (_, i) => `line ${i}\n`).join('');
  const { agent, trunk, repo } = await world(
    Object.fromEntries(FILES.map((f) => [f, start])),
    checked ? { checks: [{ name: 'quick', run: '! grep -rq "<<<<<<< yours" .', timeout_s: 20 }], parallel_checks: 3 } : {},
  );
  const crew = await Promise.all(['ann', 'ben', 'cem', 'dee'].map((n) => agent(n)));
  const landed = new Set<string>();
  let count = 0;

  const add = (p: Player, rr: Random) => {
    const path = rr.pick(FILES);
    const lines = p.read(path).split('\n');
    const line = `${p.name} ${++count}`;
    lines.splice(rr.int(lines.length), 0, line);
    p.write(path, lines.join('\n'));
    return line;
  };

  const live = async (p: Player, rr: Random) => {
    for (let round = 0; round < 4; round++) {
      await p.do('start', { title: `${p.name} round ${round}` });
      const mine: string[] = [];
      for (let step = 0; step < 5; step++) {
        const what = rr.int(6);
        if (what < 3) mine.push(add(p, rr));
        else if (what === 3) await p.do('save');
        else if (what === 4) {
          await p.do('sync').catch((error: unknown) => {
            if (!(error instanceof KnujiaError) || error.code !== 'unresolved_conflicts') throw error;
          });
          resolve(p);
        } else {
          await p.do('save');
          const before = onDisk(p.desk.dir);
          const line = add(p, rr);
          await p.do('save');
          await p.do('undo');
          assert.deepEqual(onDisk(p.desk.dir), before, `undo should take back "${line}"`);
        }
      }
      if (!mine.length) mine.push(add(p, rr));
      for (let attempt = 0; ; attempt++) {
        assert.ok(attempt < 20, 'landing never succeeded');
        const result = await p.do('land', { summary: `round ${round}`, why: 'fuzz' });
        if (result.landed) break;
        assert.equal(result.state, 'conflict', JSON.stringify(result));
        resolve(p);
      }
      for (const line of mine) landed.add(line);
      const now = Object.values(trunk()).join('\n').split('\n');
      for (const line of landed) assert.equal(now.filter((l) => l === line).length, 1, `"${line}" should be on trunk once`);
    }
  };
  await Promise.all(crew.map((p, i) => live(p, random(seed * 100 + i))));

  // Whoever syncs now sees trunk, exactly.
  for (const p of crew) {
    await p.do('sync');
    assert.deepEqual(onDisk(p.desk.dir), trunk());
  }
  for (const text of Object.values(trunk())) {
    assert.ok(!hasMarkers(text));
    const original = text.split('\n').filter((l) => l.startsWith('line '));
    assert.deepEqual(original, start.trim().split('\n'), 'the first lines are all there, in order');
  }
  assert.equal(repo.db.get<{ n: number }>(`SELECT count(*) AS n FROM changes WHERE kind = 'land'`)!.n, 1 + crew.length * 4);
}

for (const seed of [1, 2, 3]) {
  test(`four agents at once lose nothing (seed ${seed})`, () => simulate(seed, false));
  test(`four agents at once lose nothing, with checks (seed ${seed})`, () => simulate(seed, true));
}
