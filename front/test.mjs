// What the function lets through and what wakes the hub up, against a sandbox that we play ourselves: node front/test.mjs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { registerHooks } from 'node:module';
import { fileURLToPath } from 'node:url';
import { zstdCompressSync } from 'node:zlib';

const FRONT = 'f'.repeat(40);
Object.assign(process.env, { KNUJIA_FRONT: FRONT, VERCEL_ENV: 'production', VERCEL_PROJECT_PRODUCTION_URL: 'knujia.example' });
const seen = (globalThis.seen = { starts: 0, stops: 0, paths: [], headers: {}, strangers: true });
let server, port;
const wakeUp = () => new Promise((done) => {
  if (server) return done();
  seen.starts++;
  server = createServer((q, a) => {
    seen.paths.push(q.url), (seen.headers = q.headers);
    if (q.url === '/dies') return q.destroy();
    if (seen.git && /git-upload-pack$/.test(q.url)) return seen.git(q, a);
    if (q.url === '/packed') {
      const body = zstdCompressSync(Buffer.from(`<!DOCTYPE html><html lang="en"><body><h1>Knujia</h1><p>${'packed '.repeat(200)}</p></body></html>`));
      a.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-encoding': 'zstd', 'content-length': String(body.length), 'x-knujia-version': '1' });
      return a.end(body);
    }
    a.setHeader('x-knujia-version', '1');
    a.setHeader('content-security-policy', "default-src 'none'; connect-src 'self'; img-src 'self'");
    a.end(JSON.stringify({ knujia: '1', strangers: seen.strangers, known: q.headers['knujia-wakes'] !== seen.out }));
  }).listen(port, '127.0.0.1', () => { port = server.address().port, done(); });
});
const sleep = async () => { if (!server) return; await new Promise((done) => { server.close(done), server.closeAllConnections(); }), (server = undefined); };
globalThis.Sandbox = {
  get: async () => ({
    status: 'running', tags: seen.tags, update: async ({ tags }) => void (seen.tags = tags ?? seen.tags), networkPolicy: { allow: ['knujia.example'] }, domain: () => `http://127.0.0.1:${port}`, stop: async () => void seen.stops++, writeFiles: async () => {},
    runCommand: async () => (await wakeUp(), { wait: () => new Promise(() => {}) }),
  }),
};
registerHooks({
  resolve: (name, context, next) => (name.startsWith('@vercel/') ? { url: 'data:text/javascript,export const { Sandbox, Drive } = globalThis', shortCircuit: true } : next(name, context)),
  load: (url, context, next) => next(url, context),
});
// What goes online is put together from this and the programs, so that is what is tried.
const { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } = await import('node:fs');
const dir = mkdtempSync(`${(await import('node:os')).tmpdir()}/knujia-front-`);
process.on('exit', () => rmSync(dir, { recursive: true }));
mkdirSync(`${dir}/from`);
for (const kind of ['linux-x86_64', 'macos-aarch64']) writeFileSync(`${dir}/from/${kind}`, kind);
const { execFileSync } = await import('node:child_process');
execFileSync('/bin/sh', [fileURLToPath(new URL('pack.sh', import.meta.url)), `${dir}/from`, `${dir}/to`]);
await wakeUp();
const { GET, POST } = await import(`${dir}/to/api/hub.mjs`);
const ask = (path, headers = {}, method = 'GET') => (method === 'GET' ? GET : POST)(new Request(`https://knujia.example${path}`, { method, headers }));
const seal = (kind, begin) => begin + createHash('sha256').update(`${kind} ${FRONT} ${begin}`).digest('hex').slice(0, 24);
const pass = seal('wakes', '0123abcd');
const HTML = { accept: 'text/html' };
// Whoever comes in the ten seconds after somebody has woken it up is one of those who did.
let time = 0;
const { now } = Date;
Date.now = () => now() + time;
/** Whether this wakes it up, and what the answer is. */
const wakes = async (...what) => {
  await sleep();
  time += 11_000;
  const before = seen.starts, answer = await ask(...what);
  return [seen.starts > before, answer.status];
};

// Nobody but the hub's own people.
for (const path of ['/wp-login.php', '/.env', '/robots.txt', '/kim/site', '/api/login', '/api', '/api/p/kim/site/show']) assert.deepEqual((await wakes(path, HTML))[0], false, path);
for (const said of ['x', 'kn_x', `kn_x_${'0'.repeat(32)}`, `kn_x_${seal('visit', '0123abcd')}`]) {
  assert.deepEqual(await wakes('/kim/site', { cookie: `__Host-knujia=${said}; __Host-knujia-wakes=${said.split('_').pop()}`, authorization: `Bearer ${said}`, 'knujia-wakes': said }), [false, 503], said);
}
assert.deepEqual(await wakes('/kim/site', { cookie: `a=b; __Host-knujia-wakes=${pass}` }), [true, 200]);
assert.deepEqual(await wakes('/api', { 'knujia-wakes': pass }), [true, 200]);
assert.deepEqual(await wakes('/api/join', { authorization: `Bearer kn_${'a'.repeat(48)}_${pass}` }, 'POST'), [true, 200]);
// What stands in an address wakes it up until it ends, and never says more than that.
const until = (time) => seal('code', Math.floor(Date.now() / 1000 + time).toString(16).padStart(8, '0'));
for (const end of ['', '/sh']) assert.deepEqual(await wakes(`/join/abc_${until(60)}${end}`), [true, 200]);
for (const at of ['/api/door/ask', '/api/door/in', '/api/login']) assert.deepEqual(await wakes(at, { 'knujia-wakes': until(60) }, 'POST'), [true, 200], at);
assert.deepEqual((await (await ask('/api', { 'knujia-wakes': until(60) })).json()).at, undefined);
for (const old of [until(-1), pass, seal('visit', until(60).slice(0, 8))]) assert.deepEqual((await wakes(`/join/abc_${old}`))[0], false);
// Nor do they, when they only look.
assert.deepEqual(await wakes('/api?quiet', { 'knujia-wakes': pass }), [false, 200]);
assert.deepEqual(await wakes('/p/x/live', { accept: 'text/event-stream', cookie: `__Host-knujia-wakes=${pass}` }), [false, 204]);
assert.equal((await (await ask('/api?quiet')).json()).asleep, true);
// Only the hub hears where the programs lie, and only for a script that fetches one. It decides who may know.
const programs = async (path, headers) => (await wakeUp(), await ask(path, { 'knujia-wakes': pass, ...headers }), seen.headers['knujia-programs']);
const [lies, ...kinds] = (await programs('/get/abc')).split(' ');
assert.equal(await programs('/join/abc/sh'), [lies, ...kinds].join(' '));
for (const path of ['/join/abc', '/get', '/kim/site', '/api']) assert.equal(await programs(path, { 'knujia-programs': 'x' }), undefined, path);
assert.match(lies, /^[0-9a-f]{32}$/);
assert.deepEqual(kinds, ['linux-x86_64', 'macos-aarch64'].map((kind) => `${kind}=${createHash('sha256').update(readFileSync(`${dir}/to/public/program/${lies}/${kind}.gz`)).digest('hex')}`));
assert.deepEqual(readdirSync(`${dir}/to/public/program`), [lies]);
// Robots don't make us ask for the sandbox each time, and nobody listens to what they send.
await sleep();
await ask('/x');
let asked = 0;
const { get: find } = globalThis.Sandbox, { fetch } = globalThis;
globalThis.Sandbox.get = (...what) => (asked++, find(...what));
globalThis.fetch = (...what) => (asked++, fetch(...what));
for (let i = 0; i < 5; i++) assert.equal((await ask('/x')).status, 503);
assert.equal((await POST(new Request('https://knujia.example/x', { method: 'POST', body: new ReadableStream(), duplex: 'half' }))).status, 503);
assert.equal(asked, 0);
Object.assign(globalThis, { fetch }), (globalThis.Sandbox.get = find);
// Nothing comes along with it that nobody has looked at, and nothing that it brings runs while it is put online.
const [needs, lock, set] = ['package.json', 'package-lock.json', 'vercel.json'].map((name) => JSON.parse(readFileSync(`${dir}/to/${name}`)));
const { '': ourselves, ...packages } = lock.packages;
assert.deepEqual([ourselves.dependencies, set.installCommand], [needs.dependencies, 'npm ci --ignore-scripts']);
for (const [name, { resolved, integrity }] of Object.entries(packages)) assert.ok(resolved.startsWith('https://registry.npmjs.org/') && integrity.startsWith('sha512-'), name);
// The first page is a file for whoever isn't signed in, and doesn't even get here.
const { rewrites: [first] } = JSON.parse(readFileSync(`${dir}/to/vercel.json`));
assert.deepEqual(first, { source: '/', missing: [{ type: 'cookie', key: '__Host-knujia' }], destination: '/first.html' });
assert.deepEqual(await wakes('/', { cookie: `__Host-knujia=x; __Host-knujia-wakes=${pass}` }), [true, 200]);

// What is awake says where it is, and a request that breaks it is not a reason to start anything.
const place = async (...said) => (await ask('/api', ...said)).json();
assert.deepEqual(await place({ 'knujia-wakes': pass }), { knujia: '1', at: `http://127.0.0.1:${port}` });
assert.deepEqual(await place(), { knujia: '1' });
// Nor in any other way. The browser of somebody known goes there itself for the news of a page.
const rules = async (headers) => (await ask('/kim', headers)).headers.get('content-security-policy').match(/connect-src ([^;]*)/)[1];
assert.equal(await rules({ cookie: `__Host-knujia-wakes=${pass}`, 'knujia-at': 'https://evil.example' }), `'self' http://127.0.0.1:${port}`);
assert.equal(seen.headers['knujia-at'], `http://127.0.0.1:${port}`);
assert.equal(await rules({ 'knujia-at': 'https://evil.example' }), "'self'");
assert.equal(seen.headers['knujia-at'], undefined);
seen.paths = [];
assert.equal((await ask('/kim/site/live', { accept: 'text/event-stream' })).status, 204);
assert.ok(!seen.paths.includes('/kim/site/live'));
// Nobody uses up what is free in a month by sending a lot.
const send = (body, headers) => POST(new Request('https://knujia.example/api/login', { method: 'POST', body, headers, duplex: 'half' }));
const ours = { 'knujia-wakes': pass };
assert.deepEqual([(await send('x'.repeat(65_536), ours)).status, (await send('x'.repeat(8192))).status], [200, 200]);
seen.paths = [];
assert.deepEqual([(await send('x'.repeat(65_537), ours)).status, (await send('x'.repeat(8193))).status], [413, 413]);
// And strangers only say that they want to come in, or what they have of a project that they clone.
for (const path of ['/api/p/kim/site/show', '/api/x/login', '/kim/site', '/api']) assert.equal((await ask(path, {}, 'POST')).status, 401, path);
assert.equal((await ask('/kim/site/git-upload-pack', {}, 'POST')).status, 200);
const has = (size) => POST(new Request('https://knujia.example/kim/site/git-upload-pack', { method: 'POST', body: 'x'.repeat(size) }));
assert.deepEqual([(await has(65_536)).status, (await has(65_537)).status], [200, 413]);
assert.equal((await ask('/kim/site', ours, 'POST')).status, 200);
let sent = 0;
assert.equal((await send(new ReadableStream({ pull: (to) => (sent++, to.enqueue(new Uint8Array(10_000))) }))).status, 413);
assert.ok(sent < 20);
assert.equal((await send(new ReadableStream({ start: (to) => to.enqueue(new Uint8Array(1)) }))).status, 413, 'the rest never comes');
assert.ok(!seen.paths.includes('/api/login'));
const before = seen.starts;
// It may have fallen asleep in that second. Reading it again does no harm, doing it again might.
const dies = await ask('/dies'), unsure = await ask('/dies', ours, 'POST');
assert.deepEqual([dies.status, dies.headers.get('retry-after'), (await dies.json()).code], [503, '10', 'hub_down']);
assert.deepEqual([unsure.status, (await unsure.json()).code], [502, 'unsure']);
for (const name of ['expect', 'upgrade', 'keep-alive', 'te', 'trailer', 'proxy-connection', 'knujia-front', 'knujia-from', 'x-forwarded-for']) {
  assert.equal((await ask('/kim', { [name]: 'x' })).status, 200, name);
  assert.ok(seen.headers[name] !== 'x', name);
}
assert.equal(seen.headers['knujia-front'], FRONT);
assert.equal(seen.starts, before);
// Git packs its questions.
await ask('/kim', { 'git-protocol': 'version=2', 'content-encoding': 'gzip' });
assert.deepEqual([seen.headers['git-protocol'], seen.headers['content-encoding']], ['version=2', 'gzip']);

// Another name, and the end of the hub, which only it can say.
assert.equal((await GET(new Request('https://evil.example/'))).status, 421);
assert.equal((await ask('/api/asleep', { 'knujia-front': 'x' }, 'POST')).status, 404);
assert.equal((await ask('/api/asleep', { 'knujia-front': FRONT }, 'POST')).status, 409);
await sleep();
assert.equal((await ask('/api/asleep', { 'knujia-front': FRONT }, 'POST')).status, 200);
assert.equal(seen.stops, 1);

// A stranger presses the button, and has three minutes. After a few of them nobody else does, except whoever has access.
const button = { 'sec-fetch-site': 'same-origin' };
const text = await (await ask('/kim/site', HTML)).text();
assert.ok(text.includes('action="/wake?to=%2Fkim%2Fsite"'));
assert.deepEqual(await wakes('/wake?to=/kim', { 'sec-fetch-site': 'cross-site' }, 'POST'), [false, 403]);
assert.deepEqual(await wakes('/wake?to=/kim', {}, 'POST'), [false, 403]);
await sleep();
const came = await ask('/wake?to=/kim/site', button, 'POST');
assert.deepEqual([came.status, came.headers.get('location')], [303, '/kim/site']);
assert.deepEqual(await wakes('/kim', { cookie: came.headers.getSetCookie()[0].split(';')[0] }), [true, 200]);
assert.deepEqual((await wakes('/kim', { cookie: `__Host-knujia-visit=${seal('visit', '00000001')}` }))[0], false);
for (const to of ['//evil.example', '/\\evil.example', 'https://evil.example', '/a\nb']) {
  await wakeUp();
  assert.equal((await ask(`/wake?to=${encodeURIComponent(to)}`, button, 'POST')).headers.get('location'), '/', to);
}
// While it is awake a visit isn't given again, or one stranger could keep it awake for ever.
await wakeUp();
assert.deepEqual((await ask('/wake?to=/', button, 'POST')).headers.getSetCookie(), []);
const visit = came.headers.getSetCookie()[0].split(';')[0];
for (let i = 2; i < 12; i++) assert.deepEqual(await wakes('/kim', { cookie: visit }), [true, 200], i);
assert.deepEqual(await wakes('/kim', { cookie: visit }), [false, 503]);
assert.deepEqual(await wakes('/wake?to=/', button, 'POST'), [false, 503]);
assert.ok(!(await (await ask('/kim/site', HTML)).text()).includes('<button'));
// Nobody else is counted with them, and each has enough. Whoever was given a code still gets in.
const late = until(1e6);
for (let i = 0; i < 20; i++) assert.deepEqual(await wakes(`/get/abc_${late}`), [true, 200], i);
await sleep(), (time += 11_000);
assert.deepEqual((await (await ask(`/get/abc_${late}`)).json()).code, 'too_often');
const others = seal('wakes', '89abcdef');
for (let i = 0; i < 60; i++) assert.deepEqual(await wakes('/kim', { cookie: `__Host-knujia-wakes=${others}` }), [true, 200], i);
assert.deepEqual(await wakes('/kim', { cookie: `__Host-knujia-wakes=${others}` }), [false, 503]);
await sleep(), (time += 11_000);
const often = await (await ask('/api', { 'knujia-wakes': others })).json();
assert.ok(often.code === 'too_often' && /again in 4[89] minutes/.test(often.next[0]), often.next[0]);
assert.deepEqual(await wakes('/kim', { cookie: `__Host-knujia-wakes=${pass}` }), [true, 200]);

// Whoever was sent away has kept what they had. It wakes the hub up once, and then they are a stranger.
const away = `kn_x_${(seen.out = seal('wakes', '00000000'))}`;
assert.deepEqual(await wakes('/api/p/kim/site/show', { authorization: `Bearer ${away}` }, 'POST'), [true, 503]);
assert.deepEqual(await wakes('/api/p/kim/site/show', { authorization: `Bearer ${away}` }, 'POST'), [false, 503]);
// Every instance of the function knows that, also a new one.
const { POST: fresh } = await import(`${dir}/to/api/hub.mjs?fresh`);
await sleep();
const woken = seen.starts;
assert.equal((await fresh(new Request('https://knujia.example/api/p/kim/site/show', { method: 'POST', headers: { authorization: `Bearer ${away}` } }))).status, 503);
assert.equal(seen.starts, woken);
await wakeUp();
assert.equal((await ask('/kim', { cookie: `__Host-knujia-wakes=${pass}` })).status, 200);
// The function asks the hub for zstd pages, Node's fetch unpacks them to readable HTML, and the compressed length is stripped.
const packed = await ask('/packed', { cookie: `__Host-knujia-wakes=${pass}` });
assert.equal(seen.headers['accept-encoding'], 'zstd, gzip');
assert.equal(packed.headers.has('content-encoding'), false);
assert.equal(packed.headers.has('content-length'), false);
const html = await packed.text();
assert.ok(html.startsWith('<!DOCTYPE html>') && html.includes('<h1>Knujia</h1>') && html.includes('packed '.repeat(200)), html);
assert.equal((await ask('/api', { authorization: `Bearer ${away}` })).status, 401);
// Until somebody lets them in again.
seen.out = '';
assert.equal((await place({ authorization: `Bearer ${away}` })).at, `http://127.0.0.1:${port}`);
// The other instance has written them down, and forgets it when it looks again.
await sleep(), (time += 11_000);
await fresh(new Request('https://knujia.example/api/login', { method: 'POST', headers: { 'knujia-wakes': pass } }));
assert.ok(!seen.tags.gone.includes('00000000'), seen.tags.gone);
assert.equal((await fresh(new Request('https://knujia.example/api/p/kim/site/show', { method: 'POST', headers: { authorization: `Bearer ${away}` } }))).status, 200);
assert.deepEqual(await wakes('/api/p/kim/site/show', { authorization: `Bearer ${away}` }, 'POST'), [true, 200]);
// Many who come at the same moment wake it up once, and use up nothing.
const team = seal('wakes', '11111111');
for (let i = 0; i < 4; i++) {
  await sleep();
  time += 11_000;
  const all = await Promise.all(Array.from({ length: 20 }, () => ask('/api', { 'knujia-wakes': team })));
  assert.deepEqual(new Set(all.map((answer) => answer.status)), new Set([200]), i);
}

// A real Git clones a project that sleeps: that wakes the hub up, and counts as a press of the button.
const { spawn } = await import('node:child_process');
const env = { PATH: process.env.PATH, HOME: dir, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_TERMINAL_PROMPT: '0' };
const git = (...args) => execFileSync('git', args, { cwd: `${dir}/from`, env });
git('init', '-q'), git('add', '.');
git('-c', 'user.name=x', '-c', 'user.email=x', 'commit', '-qm', 'x');
seen.git = (q, a) => {
  const isHello = q.method === 'GET';
  a.writeHead(200, { 'content-type': `application/x-git-upload-pack-${isHello ? 'advertisement' : 'result'}`, 'x-knujia-version': '1' });
  if (isHello) a.write('001e# service=git-upload-pack\n0000');
  const program = spawn('git', ['upload-pack', '--stateless-rpc', ...(isHello ? ['--advertise-refs'] : []), `${dir}/from`], { env: { ...env, GIT_PROTOCOL: q.headers['git-protocol'] ?? '' } });
  q.pipe(program.stdin), program.stdout.pipe(a);
};
/** What a clone says when it comes through this instance of the function. */
const clones = async (to, path) => {
  const proxy = createServer(async (q, a) => {
    const parts = [];
    for await (const part of q) parts.push(part);
    const got = await to[q.method](new Request(`https://knujia.example${q.url}`, { method: q.method, headers: q.headers, body: q.method === 'POST' ? Buffer.concat(parts) : undefined }));
    a.writeHead(got.status, Object.fromEntries(got.headers)), a.end(Buffer.from(await got.arrayBuffer()));
  });
  await new Promise((done) => proxy.listen(0, '127.0.0.1', done));
  const program = spawn('git', ['clone', '-q', `http://127.0.0.1:${proxy.address().port}${path}`, mkdtempSync(`${dir}/clone-`)], { env });
  let said = '';
  program.stderr.on('data', (data) => (said += data));
  const code = await new Promise((done) => program.on('close', done));
  proxy.close(), proxy.closeAllConnections();
  return code === 0 ? 'cloned' : said;
};
const gits = await import(`${dir}/to/api/hub.mjs?gits`);
await sleep();
assert.equal((await gits.GET(new Request('https://knujia.example/x'))).status, 503, 'a robot was there just now');
for (let i = 0, before = seen.starts; i < 12; i++) {
  await sleep(), (time += 11_000);
  if (i < 2) assert.equal(await clones(gits, ['/kim/site', '/kim/site.git'][i]), 'cloned');
  else assert.equal((await gits.GET(new Request('https://knujia.example/kim/site/info/refs?service=git-upload-pack'))).status, 200);
  assert.equal(seen.starts, before + i + 1);
}
await sleep(), (time += 11_000);
assert.match(await clones(gits, '/kim/site'), /remote: This project is asleep, .* Clone it again in an hour\./);
// Nothing else that a Git may ask does.
const asksGit = (path, method = 'GET') => gits[method](new Request(`https://knujia.example${path}`, { method }));
for (const path of ['/kim/site/info/refs', '/kim/site/info/refs?service=git-receive-pack', '/info/refs?service=git-upload-pack', '/kim/site/git-upload-pack']) assert.equal((await asksGit(path)).status, 503, path);
assert.equal((await asksGit('/kim/site/git-upload-pack', 'POST')).headers.get('content-type'), 'text/plain; charset=utf-8');
assert.equal(server, undefined);

// The hub counts for the whole day, whoever answers in front of it.
const { POST: another, GET: get } = await import(`${dir}/to/api/hub.mjs?another`);
const press = async () => (await sleep(), (await another(new Request('https://knujia.example/wake?to=/', { method: 'POST', headers: button }))).status);
assert.equal(await press(), 303);
seen.strangers = false;
assert.equal(await press(), 503);
const starts = seen.starts;
assert.equal(await press(), 503);
const { POST: later } = await import(`${dir}/to/api/hub.mjs?later`);
assert.equal((await later(new Request('https://knujia.example/wake?to=/', { method: 'POST', headers: button }))).status, 503);
assert.equal(seen.starts, starts);
// That is over for strangers, and not for whoever has a code.
await sleep();
assert.equal((await later(new Request(`https://knujia.example/api/door/in`, { method: 'POST', headers: { 'knujia-wakes': until(60) } }))).status, 200);
await sleep();
assert.equal((await get(new Request('https://knujia.example/kim', { headers: { cookie: `__Host-knujia-wakes=${pass}` } }))).status, 200);
// It is awake now, but what strangers send costs as well, and only to come in is left for them.
seen.paths = [];
const says = async (path, headers) => (await later(new Request(`https://knujia.example${path}`, { method: 'POST', headers }))).status;
assert.deepEqual([await says('/kim/site/git-upload-pack'), await says('/api/login'), await says('/api/join'), await says('/kim/site/git-upload-pack', { 'knujia-wakes': pass })], [503, 200, 200, 200]);
assert.deepEqual(seen.paths.filter((path) => path !== '/api'), ['/api/login', '/api/join', '/kim/site/git-upload-pack']);
const full = await import(`${dir}/to/api/hub.mjs?later`), isOver = /remote: Visitors have had today .* Clone it again in \d+ hours\./;
assert.match(await clones(full, '/kim/site'), isOver);
await sleep();
assert.match(await clones(full, '/kim/site'), isOver);
assert.equal(server, undefined);
// Somebody opens an invitation elsewhere, a moment after this instance has told a robot that the hub sleeps.
await sleep();
assert.equal((await get(new Request('https://knujia.example/x'))).status, 503);
await wakeUp();
assert.deepEqual([(await get(new Request('https://knujia.example/x'))).status, (await get(new Request('https://knujia.example/assets/1/door.js'))).status], [503, 200]);
// It may be somewhere else than an instance remembers, and then whoever only listens hears that it is awake.
await wakeUp();
const quiet = async (to) => (await (await to.GET(new Request('https://knujia.example/api?quiet', { headers: { 'knujia-wakes': pass } }))).json()).asleep;
const seventh = await import(`${dir}/to/api/hub.mjs?seventh`);
assert.equal(await quiet(seventh), undefined);
await sleep();
port = 0;
await wakeUp();
assert.equal(await quiet(seventh), true, 'it looks every ten seconds');
time += 11_000;
assert.equal(await quiet(seventh), undefined);
// A new instance looks before it ends a hub that is awake, or gives somebody a visit there.
seen.strangers = true;
await wakeUp();
const stops = seen.stops;
const [fourth, fifth] = [await import(`${dir}/to/api/hub.mjs?fourth`), await import(`${dir}/to/api/hub.mjs?fifth`)];
const post = (to, path, headers) => to.POST(new Request(`https://knujia.example${path}`, { method: 'POST', headers }));
assert.equal((await post(fourth, '/api/asleep', { 'knujia-front': FRONT })).status, 409);
assert.deepEqual((await post(fifth, '/wake?to=/', button)).headers.getSetCookie(), []);
assert.equal(seen.stops, stops);
// One that can't even begin isn't started again and again, and everybody hears why.
await sleep();
assert.equal((await post(fourth, '/api/asleep?broken', { 'knujia-front': FRONT })).status, 200);
const begun = seen.starts;
const sixth = await import(`${dir}/to/api/hub.mjs?sixth`);
for (const one of [fourth, sixth]) {
  const answer = await post(one, '/api/p/kim/site/save', { authorization: `Bearer kn_x_${pass}` });
  assert.deepEqual([answer.status, (await answer.json()).code], [503, 'broken']);
  const pressed = await post(one, '/wake?to=/', button);
  assert.deepEqual([pressed.status, pressed.headers.getSetCookie()], [503, []]);
}
assert.equal(seen.starts, begun);
time += 601_000;
assert.equal((await post(sixth, '/api/p/kim/site/save', { authorization: `Bearer kn_x_${pass}` })).status, 200);

// Vercel starts nothing any more, because what is free is used up. Everybody hears that, and nobody asks Vercel each time.
await sleep();
const { get: there } = globalThis.Sandbox;
let tries = 0;
globalThis.Sandbox.get = async (what) => {
  if (what.resume) throw (tries++, Object.assign(new Error('Status code 402 is not ok'), { response: { status: 402 } }));
  return there(what);
};
const third = await import(`${dir}/to/api/hub.mjs?third`);
const comes = (path, headers, method = 'GET') => third[method](new Request(`https://knujia.example${path}`, { method, headers }));
for (let i = 0; i < 3; i++) {
  const answer = await comes('/api/p/kim/site/save', { authorization: `Bearer kn_x_${pass}` }, 'POST');
  assert.deepEqual([answer.status, (await answer.json()).code, answer.headers.has('x-knujia-version')], [503, 'used_up', true]);
}
assert.equal(tries, 1);
for (const said of [HTML, { ...HTML, cookie: `__Host-knujia=x; __Host-knujia-wakes=${pass}` }]) assert.match(await (await comes('/kim/site', said)).text(), /This hub is resting[^]*used what is free/);
assert.equal((await comes('/wake?to=/', button, 'POST')).status, 503);
// Nor is anything else that breaks there kept from them, and nobody starts a hub that has just said that it can't begin.
const eighth = await import(`${dir}/to/api/hub.mjs?eighth`);
const visits = (path, headers) => eighth.GET(new Request(`https://knujia.example${path}`, { headers }));
for (const [status, code] of [[500, 'hub_down'], [402, 'used_up']]) {
  globalThis.Sandbox.get = async () => { throw Object.assign(new Error(`Status code ${status} is not ok`), { response: { status } }); };
  const answer = await visits('/api', { 'knujia-wakes': pass });
  assert.deepEqual([answer.status, (await answer.json()).code], [503, code]);
}
// Whatever Vercel answers, robots don't make us ask it each time.
const tenth = await import(`${dir}/to/api/hub.mjs?tenth`);
let calls = 0;
globalThis.Sandbox.get = async () => { calls++; throw Object.assign(new Error('Status code 429 is not ok'), { response: { status: 429 } }); };
for (let i = 0; i < 5; i++) assert.equal((await tenth.GET(new Request('https://knujia.example/robots.txt'))).status, 503);
assert.equal(calls, 1);
const ninth = await import(`${dir}/to/api/hub.mjs?ninth`);
let begins = 0;
globalThis.Sandbox.get = async (what) => {
  const box = await there(what);
  return { ...box, runCommand: async () => (begins++, (seen.tags = { ...seen.tags, broken: String(Date.now()) }), { wait: async () => ({ exitCode: 0 }) }) };
};
await sleep();
const end = Date.now();
const tried = await ninth.GET(new Request('https://knujia.example/api', { headers: { 'knujia-wakes': pass } }));
assert.deepEqual([(await tried.json()).code, begins], ['broken', 1], Date.now() - end);
// One that doesn't wake up costs the first one the time to find that out, and says so as the hub would. So a program keeps
// what it has and doesn't ask again and again, and whoever looks sees a page.
const twelfth = await import(`${dir}/to/api/hub.mjs?twelfth`);
let asked12 = 0;
globalThis.Sandbox.get = async (what) => ({ ...(await there(what)), runCommand: async () => (asked12++, (time += 41_000), { wait: () => new Promise(() => {}) }) });
seen.tags = {};
await sleep();
const lands = () => twelfth.POST(new Request('https://knujia.example/api/p/kim/site/land', { method: 'POST', headers: { authorization: `Bearer kn_x_${pass}` } }));
for (let i = 0; i < 3; i++) {
  const answer = await lands();
  assert.deepEqual([answer.status, answer.headers.has('x-knujia-version'), (await answer.json()).code, asked12], [503, true, 'hub_down', 1]);
}
const looks = await twelfth.GET(new Request('https://knujia.example/kim/site', { headers: { ...HTML, cookie: `__Host-knujia-wakes=${pass}` } }));
assert.ok(looks.headers.get('content-type').startsWith('text/html') && (await looks.text()).includes('does not answer at the moment'));
time += 31_000;
await lands();
assert.equal(asked12, 2);
// Whoever breaks into it gets nothing out: also a sandbox from before may reach only us.
const eleventh = await import(`${dir}/to/api/hub.mjs?eleventh`);
let network;
globalThis.Sandbox.get = async (what) => ({ ...(await there(what)), networkPolicy: { allow: ['knujia.example', 'github.com'] }, update: async ({ networkPolicy }) => void (network = networkPolicy ?? network) });
seen.tags = {};
await sleep();
await eleventh.GET(new Request('https://knujia.example/api', { headers: { 'knujia-wakes': pass } }));
assert.deepEqual(network, { allow: ['knujia.example'] });
await sleep();
console.log('fine');
