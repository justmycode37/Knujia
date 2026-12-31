import assert from 'node:assert/strict';
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, renameSync, rmSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, test } from 'node:test';
import { Folder } from '../src/folder.ts';
import { hashBlob, type FileKind, type FileRef } from '../src/objects.ts';
import { random, type Random } from './helpers.ts';
import { tempDir } from './world.ts';

type Files = Record<string, [FileKind, string]>;

/** A folder on disk and a place that knows the content of every snapshot. */
function setup() {
  const dir = tempDir('folder');
  const store = join(dir, '.knujia');
  const folder = new Folder(dir, store);
  const contents = new Map<string, Buffer>();
  const refs = (files: Files) => new Map<string, FileRef>(Object.entries(files).map(([path, [kind, text]]) => {
    const data = Buffer.from(text);
    contents.set(hashBlob(data), data);
    return [path, { kind, hash: hashBlob(data) }];
  }));
  const go = (files: Files) => folder.checkout(hashBlob(Buffer.from(JSON.stringify(files))), refs(files), (hash) => contents.get(hash)!);
  const write = (path: string, text: string) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  return { dir, store, folder, go, write };
}

function onDisk(dir: string): Files {
  const out: Files = {};
  const walk = (at: string) => {
    for (const name of readdirSync(join(dir, at))) {
      if (name === '.knujia') continue;
      const path = at ? `${at}/${name}` : name;
      const s = lstatSync(join(dir, path));
      if (s.isDirectory()) walk(path);
      else if (s.isSymbolicLink()) out[path] = ['l', readlinkSync(join(dir, path))];
      else out[path] = [s.mode & 0o100 ? 'x' : 'f', readFileSync(join(dir, path), 'utf8')];
    }
  };
  walk('');
  return out;
}

const same = (a: Files, b: Files) => assert.deepEqual(Object.fromEntries(Object.entries(a).sort()), Object.fromEntries(Object.entries(b).sort()));

/** A small random snapshot. Few names, so files, directories and links often swap places. */
function randomFiles(r: Random): Files {
  const out: Files = {};
  const fill = (prefix: string, depth: number) => {
    for (const name of ['a', 'b', 'c']) {
      if (r.chance(0.35)) continue;
      const path = prefix + name;
      if (depth && r.chance(0.45)) fill(`${path}/`, depth - 1);
      else out[path] = r.chance(0.2) ? ['l', r.pick(['b', '../a', '/nowhere'])] : [r.chance(0.3) ? 'x' : 'f', r.pick(['', 'one\n', 'two\n', 'three\n'])];
    }
  };
  fill('', 2);
  return out;
}

describe('moving between snapshots', () => {
  test('always ends at exactly the snapshot, whatever changes place', () => {
    for (let seed = 1; seed <= 12; seed++) {
      const r = random(seed);
      const { dir, folder, go } = setup();
      for (let step = 0; step < 12; step++) {
        const files = randomFiles(r);
        const { backed_up } = go(files);
        same(onDisk(dir), files);
        assert.deepEqual(backed_up, [], `seed ${seed}, step ${step}: nothing here was unsaved`);
        assert.deepEqual(folder.scan().edits, {});
      }
    }
  });

  test('finds exactly the edits that lead from one snapshot to another', () => {
    for (let seed = 1; seed <= 12; seed++) {
      const r = random(seed + 100);
      const a = setup();
      const b = setup();
      const [from, to] = [randomFiles(r), randomFiles(r)];
      a.go(from);
      b.go(to);
      // Put the second snapshot's files into the first folder, the way an agent's tools would.
      for (const name of readdirSync(a.dir)) if (name !== '.knujia') rmSync(join(a.dir, name), { recursive: true });
      for (const name of readdirSync(b.dir)) if (name !== '.knujia') renameSync(join(b.dir, name), join(a.dir, name));
      const applied = new Map(Object.entries(from).map(([path, [kind, text]]) => [path, `${kind} ${hashBlob(Buffer.from(text))}`]));
      for (const [path, file] of Object.entries(a.folder.scan().edits)) {
        if (file) applied.set(path, file.join(' '));
        else applied.delete(path);
      }
      assert.deepEqual([...applied].sort(), Object.entries(to).map(([path, [kind, text]]) => [path, `${kind} ${hashBlob(Buffer.from(text))}`]).sort());
    }
  });

  test('leaves unchanged files alone', () => {
    const { dir, go } = setup();
    go({ 'a.txt': ['f', 'a'], 'b.txt': ['f', 'b'] });
    const before = lstatSync(join(dir, 'a.txt'));
    const { written } = go({ 'a.txt': ['f', 'a'], 'b.txt': ['f', 'B'] });
    assert.deepEqual(written, ['b.txt']);
    assert.equal(lstatSync(join(dir, 'a.txt')).ino, before.ino);
  });
});

describe('unsaved work', () => {
  test('is moved to a backup instead of being overwritten', () => {
    const { dir, go, write } = setup();
    go({ 'a.txt': ['f', 'a'], 'gone.txt': ['f', 'g'] });
    write('a.txt', 'my edit');
    write('gone.txt', 'another edit');
    write('new/file.txt', 'never saved');
    const { backed_up, backup } = go({ 'a.txt': ['f', 'theirs'], 'new/file.txt': ['f', 'theirs'] });
    assert.deepEqual(backed_up.sort(), ['a.txt', 'gone.txt', 'new/file.txt']);
    assert.equal(readFileSync(join(backup!, 'a.txt'), 'utf8'), 'my edit');
    assert.equal(readFileSync(join(backup!, 'gone.txt'), 'utf8'), 'another edit');
    assert.equal(readFileSync(join(backup!, 'new/file.txt'), 'utf8'), 'never saved');
    same(onDisk(dir), { 'a.txt': ['f', 'theirs'], 'new/file.txt': ['f', 'theirs'] });
  });

  test('that is ignored stays, and makes room only when its place is needed', () => {
    const { dir, go, write } = setup();
    const ignore: Files = { '.gitignore': ['f', 'build\n*.log\n'] };
    go(ignore);
    write('build/out.bin', 'big');
    write('src/debug.log', 'log');
    go({ ...ignore, 'src/a.txt': ['f', 'a'] });
    go(ignore);
    assert.ok(existsSync(join(dir, 'build/out.bin')) && existsSync(join(dir, 'src/debug.log')));
    const { backed_up, backup } = go({ ...ignore, build: ['f', 'now a file'] });
    assert.deepEqual(backed_up, ['build']);
    assert.equal(readFileSync(join(backup!, 'build/out.bin'), 'utf8'), 'big');
  });
});

describe('finding edits', () => {
  test('a file that keeps its size and has its time set back is still noticed', () => {
    const { dir, folder, go, write } = setup();
    go({ 'a.txt': ['f', 'aaa'] });
    const { atime, mtime } = lstatSync(join(dir, 'a.txt'));
    write('a.txt', 'bbb');
    utimesSync(join(dir, 'a.txt'), atime, mtime);
    assert.deepEqual(Object.keys(folder.scan().edits), ['a.txt']);
  });

  test('making a file executable is an edit', () => {
    const { dir, folder, go } = setup();
    go({ 'run.sh': ['f', 'x'] });
    chmodSync(join(dir, 'run.sh'), 0o755);
    assert.equal(folder.scan().edits['run.sh']?.[0], 'x');
  });

  test('renaming only the case is a deletion and an addition', () => {
    const { dir, folder, go } = setup();
    go({ README: ['f', 'x'] });
    renameSync(join(dir, 'README'), join(dir, 'readme'));
    const { edits } = folder.scan();
    assert.equal(edits.README, null);
    assert.equal(edits.readme?.[0], 'f');
    go({ readme: ['f', 'x'] });
    assert.deepEqual(readdirSync(dir).filter((n) => n !== '.knujia'), ['readme']);
  });

  test('versioned files count even when an ignore rule covers them', () => {
    const { folder, go, write } = setup();
    go({ '.gitignore': ['f', 'dist/\n'], 'dist/keep.js': ['f', '1'] });
    write('dist/keep.js', '2');
    write('dist/other.js', 'ignored');
    assert.deepEqual(Object.keys(folder.scan().edits), ['dist/keep.js']);
  });

  test('a directory that became a link is never followed out of the folder', () => {
    const { dir, folder, go } = setup();
    const outside = tempDir('outside');
    writeFileSync(join(outside, 'a.txt'), 'private');
    go({ 'src/a.txt': ['f', 'a'] });
    rmSync(join(dir, 'src'), { recursive: true });
    symlinkSync(outside, join(dir, 'src'));
    const { edits } = folder.scan();
    assert.deepEqual(edits['src/a.txt'], null);
    assert.equal(edits.src?.[0], 'l');
    go({ 'src/a.txt': ['f', 'new'] });
    assert.equal(readFileSync(join(outside, 'a.txt'), 'utf8'), 'private');
    assert.equal(readFileSync(join(dir, 'src/a.txt'), 'utf8'), 'new');
  });

  test('names that can\'t be stored are reported, not dropped in silence', () => {
    const { folder, write } = setup();
    write('bad\nname.txt', 'x');
    write('ok.txt', 'x');
    const { edits, skipped } = folder.scan();
    assert.deepEqual(Object.keys(edits), ['ok.txt']);
    assert.deepEqual(skipped, ['bad\nname.txt']);
  });
});
