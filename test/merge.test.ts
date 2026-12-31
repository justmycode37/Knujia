import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, test } from 'node:test';
import { Db } from '../src/db.ts';
import { hasMarkers, mergeText, mergeTrees } from '../src/merge.ts';
import { EMPTY_TREE, OBJECT_SCHEMA, Objects } from '../src/objects.ts';
import { random, type Random } from './helpers.ts';

const lines = (...l: string[]) => l.map((x) => `${x}\n`).join('');

describe('mergeText', () => {
  test('changes in different places combine', () => {
    const m = mergeText(lines('a', 'b', 'c', 'd', 'e'), lines('A', 'b', 'c', 'd', 'e'), lines('a', 'b', 'c', 'd', 'E'));
    assert.equal(m.text, lines('A', 'b', 'c', 'd', 'E'));
    assert.equal(m.regions.length, 0);
  });

  test('the same change on both sides is not a conflict', () => {
    const m = mergeText(lines('a', 'b'), lines('a', 'x', 'b'), lines('a', 'x', 'b'));
    assert.equal(m.text, lines('a', 'x', 'b'));
  });

  test('a conflict carries all three versions and leaves markers', () => {
    const m = mergeText(lines('a', 'b', 'c'), lines('a', 'mine', 'c'), lines('a', 'theirs', 'c'));
    assert.deepEqual(m.regions, [{ line: 2, your_line: 2, base: 'b\n', yours: 'mine\n', trunk: 'theirs\n' }]);
    assert.ok(hasMarkers(m.text));
    assert.ok(!hasMarkers('<<<<<<< HEAD\n=======\n>>>>>>> main\n'));
  });

  const base = lines('function a() {', '  return 1;', '}');
  const add = (name: string, n: number) => base + lines('', `function ${name}() {`, `  return ${n};`, '}');

  test('two new functions in the same spot are both kept, whole', () => {
    const m = mergeText(base, add('b', 2), add('c', 3), { keepBoth: true });
    assert.equal(m.regions.length, 0);
    assert.deepEqual(m.keptBoth, [4]);
    assert.equal(m.text, add('c', 3) + lines('', 'function b() {', '  return 2;', '}'));
  });

  test('without keepBoth that is a conflict', () => {
    assert.equal(mergeText(base, add('b', 2), add('c', 3)).regions.length, 1);
  });

  test('two versions of the same addition are a conflict even with keepBoth', () => {
    assert.equal(mergeText(base, add('b', 2), add('b', 3), { keepBoth: true }).regions.length, 1);
    assert.equal(mergeText(base, `${base}x = 1\n`, `${base}x = 1\ny = 2\n`, { keepBoth: true }).regions.length, 1);
  });

  test('changes to neighbouring lines are both kept with keepBoth, and reported', () => {
    const b = lines('a', 'b', 'c');
    const cases = [
      [lines('A', 'b', 'c'), lines('a', 'B', 'c'), lines('A', 'B', 'c'), [2]],
      [lines('a', 'x', 'b', 'c'), lines('a', 'B', 'c'), lines('a', 'x', 'B', 'c'), [3]],
      [lines('a', 'B', 'c'), lines('a', 'b', 'x', 'c'), lines('a', 'B', 'x', 'c'), [3]],
      [lines('b', 'c'), lines('a', 'B', 'c'), lines('B', 'c'), [1]],
      [lines('A', 'b', 'c'), lines('a', 'b', 'C'), lines('A', 'b', 'C'), []],
    ] as const;
    for (const [y, t, want, at] of cases) {
      const m = mergeText(b, y, t, { keepBoth: true });
      assert.deepEqual([m.text, m.regions.length, m.keptBoth], [want, 0, at], JSON.stringify([y, t]));
      assert.equal(mergeText(b, t, y, { keepBoth: true }).text, want);
      if (at.length) assert.equal(mergeText(b, y, t).regions.length, 1);
    }
    assert.equal(mergeText(b, lines('X', 'c'), lines('a', 'B', 'c'), { keepBoth: true }).regions.length, 1);
  });

  test('kept blocks never run together when a file has no final line break', () => {
    const m = mergeText('a\n', 'a\nmine', 'a\ntheirs', { keepBoth: true });
    assert.equal(m.text, 'a\ntheirs\nmine');
  });

  test('bytes that are not UTF-8 survive', () => {
    const latin = (s: string) => Buffer.from(s, 'latin1').toString('latin1');
    const m = mergeText(latin('\xe9\na\nb\nc\n'), latin('\xe9\nA\nb\nc\n'), latin('\xe9\na\nb\nC\xff\n'));
    assert.equal(m.text, latin('\xe9\nA\nb\nC\xff\n'));
  });
});

function edit(r: Random, source: string[], tag: string): string[] {
  const out = [...source];
  for (let n = 1 + r.int(3); n > 0; n--) {
    const at = r.int(out.length + 1);
    const what = r.int(3);
    if (what === 0) out.splice(at, 0, `${tag}${r.int(1000)}\n`);
    else if (what === 1) out.splice(at, 1 + r.int(2));
    else out.splice(at, 1, `${tag}${r.int(1000)}\n`);
  }
  return out;
}

test('agrees with git merge-file on what conflicts and on the clean result', () => {
  const r = random(7);
  const dir = mkdtempSync(join(tmpdir(), 'knujia-merge-'));
  // One big file, with separators no edit touches, compares thousands of cases in one git run.
  const separator = (i: number) => Array.from({ length: 4 }, (_, n) => `separator ${i}.${n}\n`).join('');
  const cases = Array.from({ length: 2500 }, (_, i) => {
    // Distinct lines give one obvious alignment, so the two tools can be compared exactly.
    const base = Array.from({ length: 6 + r.int(14) }, (_, n) => `line ${i}.${n}\n`);
    return { b: base.join(''), y: edit(r, base, `y${i}.`).join(''), t: edit(r, base, `t${i}.`).join('') };
  });
  for (const side of ['b', 'y', 't'] as const) {
    writeFileSync(join(dir, side), cases.map((c, i) => c[side] + separator(i)).join(''));
  }
  const git = spawnSync('git', ['merge-file', '-p', 'y', 'b', 't'], { cwd: dir, encoding: 'utf8', maxBuffer: 1 << 28 });
  let rest = git.stdout;
  let clean = 0;
  cases.forEach(({ b, y, t }, i) => {
    const end = rest.indexOf(separator(i));
    const expected = rest.slice(0, end);
    rest = rest.slice(end + separator(i).length);
    const ours = mergeText(b, y, t);
    const conflict = expected.includes('<<<<<<< ');
    assert.equal(ours.regions.length > 0, conflict, `case ${i}: ${JSON.stringify({ b, y, t })}`);
    if (conflict) return;
    assert.equal(ours.text, expected, `case ${i}`);
    clean++;
  });
  assert.ok(clean > 500 && clean < 2000, `${clean} clean cases`);
});

test('merging never loses or invents lines, whichever side is which', () => {
  const r = random(9);
  for (let i = 0; i < 3000; i++) {
    const base = Array.from({ length: r.int(12) }, () => `${r.pick(['a', 'b', 'c', '}', ''])}\n`);
    const y = edit(r, base, 'y').join('');
    const t = edit(r, base, 't').join('');
    const b = base.join('');
    assert.equal(mergeText(b, y, b).text, y);
    assert.equal(mergeText(b, b, t).text, t);
    assert.equal(mergeText(b, y, y).text, y);
    const one = mergeText(b, y, t);
    const two = mergeText(b, t, y);
    assert.equal(one.regions.length, two.regions.length);
    if (!one.regions.length) assert.equal(one.text, two.text);
    const both = mergeText(b, y, t, { keepBoth: true });
    for (const tag of ['y', 't']) {
      for (const line of (tag === 'y' ? y : t).split('\n').filter((l) => l.startsWith(tag))) {
        assert.ok(both.text.includes(line), `lost ${line}`);
      }
    }
  }
});

describe('mergeTrees', () => {
  const objects = new Objects(new Db(':memory:', OBJECT_SCHEMA));
  const snap = (files: Record<string, string>) =>
    objects.apply(EMPTY_TREE, Object.entries(files).map(([path, text]) => ({
      path, file: { kind: 'f' as const, hash: objects.putBlob(Buffer.from(text)) },
    }))).tree;
  const read = (tree: string) =>
    Object.fromEntries([...objects.files(tree)].map(([p, f]) => [p, objects.blob(f.hash).toString()]));
  const body = lines(...Array.from({ length: 12 }, (_, i) => `const v${i} = ${i};`));

  test('unrelated files combine', () => {
    const m = mergeTrees(objects, snap({ a: '1\n' }), snap({ a: '1\n', 'x/b': '2\n' }), snap({ a: '3\n' }));
    assert.deepEqual(read(m.tree), { a: '3\n', 'x/b': '2\n' });
    assert.deepEqual(m.conflicts, []);
  });

  test('an edit follows a file the other side moved, both ways round', () => {
    const base = snap({ 'old.ts': body, k: 'k\n' });
    const moved = snap({ 'new/place.ts': body.replace('v0 = 0', 'v0 = 100'), k: 'k\n' });
    const edited = snap({ 'old.ts': body.replace('v9 = 9', 'v9 = 900'), k: 'k\n' });
    const want = { 'new/place.ts': body.replace('v0 = 0', 'v0 = 100').replace('v9 = 9', 'v9 = 900'), k: 'k\n' };
    for (const [y, t] of [[moved, edited], [edited, moved]] as const) {
      const m = mergeTrees(objects, base, y, t);
      assert.deepEqual(m.conflicts, []);
      assert.deepEqual(read(m.tree), want);
    }
  });

  test('changed here, deleted there keeps the changed file and says so', () => {
    const base = snap({ a: body, k: 'k\n' });
    const gone = snap({ k: 'k\n' });
    const edited = snap({ a: `${body}more\n`, k: 'k\n' });
    const one = mergeTrees(objects, base, edited, gone);
    const two = mergeTrees(objects, base, gone, edited);
    assert.equal(one.conflicts[0]?.type, 'you changed, trunk deleted');
    assert.equal(two.conflicts[0]?.type, 'you deleted, trunk changed');
    assert.deepEqual(read(one.tree), read(edited));
    assert.deepEqual(read(two.tree), read(edited));
  });

  test('two different new files at one path conflict, and are never pasted together', () => {
    const m = mergeTrees(objects, snap({ k: 'k\n' }), snap({ k: 'k\n', n: 'mine\n' }), snap({ k: 'k\n', n: 'theirs\n' }), { keepBoth: true });
    assert.equal(m.conflicts[0]?.type, 'both added');
  });

  test('a file and a folder with one name both survive', () => {
    const base = snap({ k: 'k\n' });
    const m = mergeTrees(objects, base, snap({ k: 'k\n', 'a/b': 'mine\n' }), snap({ k: 'k\n', a: 'theirs\n' }));
    assert.equal(m.conflicts[0]?.type, 'path clash');
    assert.deepEqual(read(m.tree), { k: 'k\n', a: 'theirs\n', 'a.yours/b': 'mine\n' });
    const n = mergeTrees(objects, base, snap({ k: 'k\n', a: 'mine\n' }), snap({ k: 'k\n', 'a/b': 'theirs\n' }));
    assert.deepEqual(read(n.tree), { k: 'k\n', 'a/b': 'theirs\n', 'a.yours': 'mine\n' });
  });

  test('names that differ only by case are a clash, because macOS can hold just one', () => {
    const m = mergeTrees(objects, snap({ k: 'k\n' }), snap({ k: 'k\n', 'Docs/x': 'mine\n' }), snap({ k: 'k\n', 'docs/x': 'theirs\n' }));
    assert.deepEqual(read(m.tree), { k: 'k\n', 'docs/x': 'theirs\n', 'Docs.yours/x': 'mine\n' });
  });

  test('binary files are never merged by lines', () => {
    const bin = (n: number) => String.fromCharCode(0, n, 10, 1, 10);
    const m = mergeTrees(objects, snap({ a: bin(1) }), snap({ a: bin(2) }), snap({ a: bin(3) }));
    assert.equal(m.conflicts[0]?.type, 'binary');
    assert.deepEqual(read(m.tree), { a: bin(2) });
  });

  test('both sides moving a file to different places is a conflict', () => {
    const m = mergeTrees(objects, snap({ a: body }), snap({ b: body }), snap({ c: body }));
    assert.equal(m.conflicts[0]?.type, 'both renamed');
  });
});
