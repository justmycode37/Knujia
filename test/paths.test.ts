import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { Ignore } from '../src/ignore.ts';
import { cleanPattern, covers, overlaps, pathProblem } from '../src/paths.ts';

test('paths that could escape the folder or plant a Git config are refused', () => {
  for (const bad of ['', '/etc/passwd', '../x', 'a/../b', 'a//b', 'a/', './a', 'a\\b', 'a\0b', 'a\nb', '.git/config', 'x/.GIT/hooks/pre-commit', '.g\u200cit/config', '.git./x', 'git~1/x', '.knujia/config.json']) {
    assert.ok(pathProblem(bad), JSON.stringify(bad));
  }
  for (const ok of ['a', 'src/a b.ts', '.gitignore', '.github/x.yml', 'a/...b', 'ünï/ço']) assert.equal(pathProblem(ok), null, ok);
});

test('a pattern covers paths', () => {
  const yes = [['src', 'src/a.ts'], ['src/a.ts', 'src/a.ts'], ['src/**', 'src/a/b'], ['**/*.ts', 'a.ts'], ['**/*.ts', 'x/y/a.ts'], ['src/*.{ts,js}', 'src/a.js'], ['**', 'anything/at/all'], ['a?c', 'abc']];
  const no = [['src', 'srcs/a.ts'], ['*.ts', 'src/a.ts'], ['src/a.ts', 'src/a.tsx'], ['src/*.ts', 'src/x/a.ts'], ['a.c', 'abc']];
  for (const [p, f] of yes) assert.ok(covers(p!, f!), `${p} should cover ${f}`);
  for (const [p, f] of no) assert.ok(!covers(p!, f!), `${p} should not cover ${f}`);
});

test('overlapping patterns are found', () => {
  const yes = [['src', 'src/auth/login.ts'], ['src/**/*.ts', 'src/auth'], ['*.ts', 'a*'], ['**/index.ts', 'src/ui'], ['src/{a,b}', 'src/b/c'], ['**', 'x']];
  const no = [['src/a', 'src/b'], ['src/a.ts', 'src/b.ts'], ['docs', 'src'], ['src/a*.ts', 'src/b*.ts']];
  for (const [p, q] of yes) assert.ok(overlaps(p!, q!) && overlaps(q!, p!), `${p} and ${q}`);
  for (const [p, q] of no) assert.ok(!overlaps(p!, q!) && !overlaps(q!, p!), `${p} and ${q}`);
});

test('a hostile pattern cannot stall matching', () => {
  const start = performance.now();
  covers(cleanPattern('*a'.repeat(200)), 'a'.repeat(1000));
  overlaps('{a,b}'.repeat(30), '**/'.repeat(60) + 'x');
  assert.ok(performance.now() - start < 1500);
});

test('patterns are cleaned, and cannot leave the repo', () => {
  assert.equal(cleanPattern('./src/auth/'), 'src/auth');
  assert.equal(cleanPattern('/'), '**');
  assert.throws(() => cleanPattern('../other'));
});

test('ignore rules match git', () => {
  const rules = ['*.log', '!keep.log', '/root.txt', 'build/', 'docs/*.md', '**/deep/file', 'a/**/z', 'x/**', '\\#lit', 'sp\\ ', 'tail   ', 'cls[0-9].t', 'neg[!a].t', '?.one', '# comment', '', 'dir/sub/', '*.tmp\r'];
  const files = ['a.log', 'keep.log', 'q/a.log', 'q/keep.log', 'root.txt', 'q/root.txt', 'build/x', 'q/build/x', 'build2', 'docs/a.md', 'docs/q/a.md', 'deep/file', 'q/deep/file', 'q/deep/file2', 'a/z', 'a/b/z', 'a/b/c/z', 'x/y', '#lit', 'sp ', 'tail', 'cls1.t', 'clsa.t', 'nega.t', 'negb.t', 'a.one', 'ab.one', 'dir/sub/f', 'q/dir/sub/f', 'z.tmp'];
  const dir = mkdtempSync(join(tmpdir(), 'knujia-ignore-'));
  writeFileSync(join(dir, '.gitignore'), rules.join('\n'));
  execFileSync('git', ['init', '-q'], { cwd: dir });
  const git = new Set(spawnSync('git', ['check-ignore', '--no-index', '-z', '--stdin'], { cwd: dir, input: files.join('\0'), encoding: 'utf8' }).stdout.split('\0'));
  const ignore = new Ignore().with('', rules.join('\n'));
  const ignored = (path: string) => {
    const parts = path.split('/');
    return parts.some((_, i) => ignore.ignores(parts.slice(0, i + 1).join('/'), i < parts.length - 1));
  };
  for (const f of files) assert.equal(ignored(f), git.has(f), f);
});

test('nested ignore files override their parents, and secrets are ignored by default', () => {
  const root = new Ignore().with('', '*.gen\n');
  assert.ok(root.ignores('a/x.gen', false));
  assert.ok(!root.with('a', '!x.gen').ignores('a/x.gen', false));
  assert.ok(root.ignores('.env', false) && root.ignores('app/.env.local', false) && !root.ignores('.env.example', false));
  assert.ok(!root.with('', '!.env').ignores('.env', false));
});
