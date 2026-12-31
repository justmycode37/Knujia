import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, test } from 'node:test';
import { machine } from './shell.ts';
import { tempDir } from './world.ts';

/** A Git repository with a bit of everything in its history. */
function gitRepo() {
  const dir = tempDir('repo');
  let at = 1_700_000_000;
  const git = (...args: string[]) => execFileSync('git', args, {
    cwd: dir, encoding: 'utf8',
    env: {
      PATH: process.env.PATH, HOME: dir, GIT_CONFIG_GLOBAL: '/dev/null', GIT_AUTHOR_NAME: 'Ada', GIT_AUTHOR_EMAIL: 'a@example.com',
      GIT_COMMITTER_NAME: 'Ada', GIT_COMMITTER_EMAIL: 'a@example.com', GIT_AUTHOR_DATE: `${at} +0000`, GIT_COMMITTER_DATE: `${at++} +0000`,
    },
  });
  const write = (path: string, text: string) => {
    mkdirSync(join(dir, path, '..'), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  const commit = (message: string) => {
    git('add', '-A');
    git('commit', '-q', '-m', message);
  };
  git('init', '-q', '-b', 'main');
  write('a.txt', 'one\ntwo\nthree\n');
  write('run.sh', '#!/bin/sh\necho hi\n');
  chmodSync(join(dir, 'run.sh'), 0o755);
  symlinkSync('a.txt', join(dir, 'link'));
  write('dir/über name.txt', 'ü\n');
  write('old.txt', 'goes away\n');
  commit('Begin');
  write('a.txt', 'one\nTWO\nthree\n');
  commit('Make two loud\n\nIt was too quiet.');
  git('checkout', '-q', '-b', 'side');
  git('mv', 'dir/über name.txt', 'moved.txt');
  commit('Move the file');
  git('checkout', '-q', 'main');
  rmSync(join(dir, 'old.txt'));
  commit('Remove old');
  git('merge', '-q', '--no-ff', '-m', 'Merge side', 'side');
  return { dir, git, write };
}

describe('a project with a Git history', () => {
  test('brings it along, and keeps what was not committed', async () => {
    const { kn, hub } = await machine();
    const { dir, git, write } = gitRepo();
    write('a.txt', 'one\nTWO\nthree\nfour\n');
    write('untracked.txt', 'new\n');
    const made = (await kn(dir, ['init', '--hub', hub, '--name', 'demo', '--json'])).json;
    assert.equal(made.history, '4 commits from Git');
    assert.deepEqual(made.not_landed_yet.sort(), ['a.txt', 'untracked.txt']);

    const [all, line, agent] = await Promise.all([
      kn(dir, ['history', '--json']), kn(dir, ['history', '--path', 'a.txt', '--lines', '2', '--json']), kn(dir, ['start', '--as', 'neon-1', '--title', 'Look', '--json']),
    ]);
    assert.deepEqual(all.json.changes.map((c: { summary: string }) => c.summary), ['Merge side', 'Remove old', 'Make two loud', 'Begin', 'Create demo']);
    assert.deepEqual(line.json.changes.map((c: { summary: string }) => c.summary), ['Make two loud', 'Begin']);
    assert.equal(line.json.changes[0].why, 'It was too quiet.');
    assert.equal(line.json.changes[0].by, 'Ada');
    assert.equal(line.json.changes[0].was, 'two\n');

    // An agent's directory holds what was committed, exactly.
    const desk = agent.json.directory as string;
    assert.equal(readFileSync(join(desk, 'a.txt'), 'utf8'), 'one\nTWO\nthree\n');
    assert.equal(readFileSync(join(desk, 'moved.txt'), 'utf8'), 'ü\n');
    assert.equal(readlinkSync(join(desk, 'link')), 'a.txt');
    assert.ok(lstatSync(join(desk, 'run.sh')).mode & 0o100);
    assert.ok(!existsSync(join(desk, 'old.txt')) && !existsSync(join(desk, 'untracked.txt')));

    // Git doesn't notice, apart from the file that connects agents.
    assert.deepEqual(git('status', '--porcelain').trim().split('\n').map((l) => l.trim()).sort(), ['?? .mcp.json', '?? untracked.txt', 'M a.txt']);

    // The person's own edits land like anyone's, without calling start.
    const landed = (await kn(dir, ['land', 'Add four', '--why', 'It was missing.', '--json'])).json;
    assert.match(landed.landed, /^C6$/);
    assert.match((await kn(dir, ['init'])).err, /already is a Knujia project/);
  });

  test('that is longer than wanted begins with everything there was', async () => {
    const { kn, hub } = await machine();
    const { dir } = gitRepo();
    const made = (await kn(dir, ['init', '--hub', hub, '--depth', '2', '--json'])).json;
    assert.equal(made.history, '2 commits from Git');
    assert.equal(made.not_landed_yet, undefined);
    assert.equal((await kn(dir, ['show', 'trunk', 'a.txt', '--json'])).json.content, 'one\nTWO\nthree\n');
  });
});

describe('agents in a shell', () => {
  test('work from start to landing, and exit codes tell how it went', async () => {
    const { kn, hub } = await machine();
    const dir = tempDir('project');
    writeFileSync(join(dir, 'package.json'), JSON.stringify({ scripts: { test: 'node check.js' } }));
    writeFileSync(join(dir, 'check.js'), 'process.exit(require("./value.js") === 1 ? 0 : 1);\n');
    writeFileSync(join(dir, 'value.js'), 'module.exports = 1;\n');
    const made = (await kn(dir, ['init', '--hub', hub, '--json'])).json;
    assert.equal(made.history, '3 files');
    assert.deepEqual(made.checks, ['npm run --silent test']);

    const { directory: desk, you } = (await kn(dir, ['start', 'Raise the value', '--model', 'gemini-4-neon', '--as', 'neon-7', '--json'])).json;
    assert.equal(you, 'neon-7');
    writeFileSync(join(desk, 'value.js'), 'module.exports = 2;\n');
    // Inside its directory an agent needs no name.
    const failed = await kn(desk, ['land', 'Raise it', '--why', 'Two is more.', '--wait-s', '30']);
    assert.equal(failed.code, 1);
    assert.match(failed.out, /The check "test" failed/);
    writeFileSync(join(desk, 'check.js'), 'process.exit(require("./value.js") === 2 ? 0 : 1);\n');
    const landed = await kn(desk, ['land', 'Raise it', '--why', 'Two is more.', '--wait-s', '30']);
    assert.equal(landed.code, 0, landed.out + landed.err);
    assert.match(landed.out, /^landed: C3/m);
    assert.match(landed.out, /T2 is done|T1 is done/);
  });

  test('are recognised by their session, and asked for a name if there is none', async () => {
    const { kn, hub } = await machine();
    const dir = tempDir('project');
    writeFileSync(join(dir, 'a.txt'), 'a');
    await kn(dir, ['init', '--hub', hub]);
    const session = { CLAUDE_CODE_SESSION_ID: 'abc' };
    const first = (await kn(dir, ['start', 'x', '--model', 'claude-opus-5-6', '--json'], session)).json;
    const again = (await kn(dir, ['start', '--json'], session)).json;
    assert.deepEqual([first.you, again.you, again.resumed], ['opus-1', 'opus-1', true]);
    const other = (await kn(dir, ['start', 'y', '--json'], { CODEX_THREAD_ID: 'def' })).json;
    assert.equal(other.you, 'codex-1');
    const nobody = await kn(dir, ['status'], { AI_AGENT: '1' });
    assert.equal(nobody.code, 1);
    assert.match(nobody.err, /--as neon-1/);
  });

  test('get help they can use when they get something wrong', async () => {
    const { kn, hub } = await machine();
    const dir = tempDir('project');
    writeFileSync(join(dir, 'a.txt'), 'a');
    await kn(dir, ['init', '--hub', hub]);
    const [option, command, words, json, outside, help] = await Promise.all([
      kn(dir, ['land', '--sumary', 'x']), kn(dir, ['push']), kn(dir, ['land', 'one', 'two']), kn(dir, ['show', 'T99', '--json']), kn(tempDir('elsewhere'), ['status']), kn(dir, ['help', 'land']),
    ]);
    assert.match(option.err, /no option --sumary\. Options: --summary, --why/);
    assert.match(command.err, /no command "push"/);
    assert.match(words.err, /"two" is one word too many/);
    assert.equal(json.json.error.code, 'not_found');
    assert.match(outside.err, /knujia init/);
    assert.match(help.out, /--why .*Required/);
    assert.ok([option, command, words, json, outside].every((r) => r.code === 1));
  });

  test('find the hub running again after it was stopped', async () => {
    const { kn, hub } = await machine();
    const dir = tempDir('project');
    writeFileSync(join(dir, 'a.txt'), 'a');
    await kn(dir, ['init', '--hub', hub]);
    assert.match((await kn(dir, ['stop'])).out, /Stopped/);
    assert.match((await kn(dir, ['stop'])).out, /not running/);
    assert.equal((await kn(dir, ['status', '--json'])).json.trunk.change, 'C2');
  });
});
