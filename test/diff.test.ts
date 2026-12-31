import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { hunks, matchBlocks, splitLines, unifiedHunks } from '../src/diff.ts';
import { random } from './helpers.ts';

const lcs = (a: string[], b: string[]) => {
  const t = Array.from({ length: a.length + 1 }, () => new Array<number>(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      t[i]![j] = a[i] === b[j] ? 1 + t[i + 1]![j + 1]! : Math.max(t[i + 1]![j]!, t[i]![j + 1]!);
  return t[0]![0]!;
};

test('splitLines keeps every byte', () => {
  for (const text of ['', 'a', 'a\n', '\n\n', 'a\r\nb', 'a\nb\n']) assert.equal(splitLines(text).join(''), text);
});

test('matched blocks are ordered, equal and near the longest possible', () => {
  const r = random(1);
  let found = 0;
  let best = 0;
  for (let i = 0; i < 1500; i++) {
    const word = () => r.pick(['a', 'b', 'c', 'd', 'e', 'f'].slice(0, 2 + r.int(5)));
    const a = Array.from({ length: r.int(14) }, word);
    const b = Array.from({ length: r.int(14) }, word);
    let pa = 0;
    let pb = 0;
    for (const { a: ai, b: bi, len } of matchBlocks(a, b)) {
      assert.ok(ai >= pa && bi >= pb && len > 0);
      assert.deepEqual(a.slice(ai, ai + len), b.slice(bi, bi + len));
      pa = ai + len;
      pb = bi + len;
      found += len;
    }
    assert.ok(pa <= a.length && pb <= b.length);
    best += lcs(a, b);
  }
  assert.ok(found / best > 0.95, `matched ${found} of ${best}`);
});

test('without unique lines the match is the longest one', () => {
  const r = random(2);
  for (let i = 0; i < 500; i++) {
    const twice = (n: number) => Array.from({ length: n }, () => r.pick(['x', 'y'])).flatMap((c) => [c, c]);
    const a = ['x', 'x', 'y', 'y', ...twice(r.int(5))];
    const b = ['y', 'y', 'x', 'x', ...twice(r.int(5))];
    assert.equal(matchBlocks(a, b).reduce((n, m) => n + m.len, 0), lcs(a, b));
  }
});

test('a large rewrite stays fast', () => {
  const a = Array.from({ length: 40_000 }, (_, i) => `${i % 7}\n`);
  const b = Array.from({ length: 40_000 }, (_, i) => `${(i * 3) % 11}\n`);
  const start = performance.now();
  hunks(a, b);
  assert.ok(performance.now() - start < 3000);
});

test('unified diffs apply with git', () => {
  const r = random(3);
  const dir = mkdtempSync(join(tmpdir(), 'knujia-diff-'));
  let patch = '';
  const expected: string[] = [];
  for (let i = 0; i < 60; i++) {
    const lines = Array.from({ length: 5 + r.int(30) }, (_, n) => `line ${n} ${r.int(4)}`);
    const edited = lines.flatMap((l) => (r.chance(0.1) ? [] : r.chance(0.15) ? [l, `new ${r.int(99)}`] : [l]));
    const end = (chance: number) => (r.chance(chance) ? '' : '\n');
    const before = lines.join('\n') + end(0.3);
    const after = `${edited.join('\n')} changed${end(0.3)}`;
    writeFileSync(join(dir, `f${i}`), before);
    patch += `--- a/f${i}\n+++ b/f${i}\n${unifiedHunks(before, after)}`;
    expected.push(after);
  }
  writeFileSync(join(dir, 'p.diff'), patch);
  execFileSync('git', ['apply', '--unsafe-paths', 'p.diff'], { cwd: dir, env: { ...process.env, GIT_CEILING_DIRECTORIES: tmpdir() } });
  const got = execFileSync('sh', ['-c', 'for i in $(seq 0 59); do cat f$i; printf "\\0"; done'], { cwd: dir }).toString();
  assert.deepEqual(got.split('\0').slice(0, 60), expected);
});
