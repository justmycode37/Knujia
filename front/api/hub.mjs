// What stands at the address of a hub on Vercel. The hub itself runs in a sandbox and has its data on a drive. It sleeps
// when nothing happens, and this wakes it up when somebody needs it. Programs hear from here where the hub is and then go
// there themselves; browsers only ever come through here.
import { Drive } from '@vercel/drives';
import { Sandbox } from '@vercel/sandbox';
import { createHash, randomUUID, timingSafeEqual } from 'node:crypto';
import { readFileSync } from 'node:fs';

const { KNUJIA_FRONT: FRONT = '', VERCEL_ENV, VERCEL_URL, VERCEL_PROJECT_PRODUCTION_URL, VERCEL_AUTOMATION_BYPASS_SECRET } = process.env;
const IS_REAL = VERCEL_ENV === 'production';
const HOST = IS_REAL ? VERCEL_PROJECT_PRODUCTION_URL : VERCEL_URL;
// One sandbox and one drive for each, and a drive goes to one sandbox only. So there are never two hubs with the same data.
const NAME = IS_REAL ? 'hub' : 'hub-preview';
const REGION = 'fra1';
const PORT = 7420;
// It can't grow later. The free plan has 15 GB, and what isn't used costs nothing.
const ROOM = 12 * 2 ** 30;
// The longest that a sandbox may run at a time.
const SESSION = 45 * 60_000;
// Nobody waits longer than this for a hub that wakes up.
const PATIENCE = 40_000;
// What the hub may reach: only us, to say that it sleeps. If somebody breaks into it, nothing gets out to anywhere else.
const NETWORK = { allow: [HOST] };
// Being awake is what costs. So often it is woken up, and in how many seconds: by all strangers together, by each of those
// whom the hub has let in, and with each code that lets somebody in. Sixty in an hour is as much as being awake all the
// time. This is only what one instance of this function remembers. How long strangers have it awake the hub counts itself.
const MOST = { stranger: [12, 3600], known: [60, 3600], code: [20, 86400] };
// How long a stranger who has woken it up may go on.
const VISIT = 3 * 60;
// What comes through here counts twice for what is free in a month. Programs take what is large to the hub themselves, and
// a stranger has little to say: that they want to come in, or, which is longer, what they have of a project that they clone.
const BODY = 64 << 10;
const LITTLE = 8 << 10;
const COMES = /^\/api\/(door\/[a-z]+|login|join|logout)$/;
// Git can't press a button. So the first question of a clone wakes the hub up as the button does.
const CLONES = /^\/[^/]+\/[^/]+\/(info\/refs\?service=git-upload-pack|git-upload-pack)$/;
const PROGRAM = 'linux-x86_64.gz';
// The scripts that fetch the program, which hear from us where it lies: see pack.sh.
const FETCHES = /^\/(join\/[^/]+\/sh|get\/[^/]+)$/;
// What goes on to the hub. The rest is between a browser and Vercel, or it is somebody who says that they are us.
const PASSED_ON = /^(accept|accept-language|authorization|content-encoding|content-type|cookie|git-protocol|if-.*|origin|range|referer|sec-fetch-.*|user-agent|x-knujia-.*|knujia-quiet)$/;

const file = (path) => readFileSync(new URL(`../${path}`, import.meta.url));
const nap = (ms) => new Promise((done) => setTimeout(done, ms));
const sha256 = (data) => createHash('sha256').update(data).digest();
const isSame = (a, b) => timingSafeEqual(sha256(a), sha256(b));
const seconds = () => Math.floor(Date.now() / 1000);

if (FRONT.length < 32) throw new Error('KNUJIA_FRONT has to be a secret of at least 32 characters');

let at, version, waking, closed = 0, found = 0;
// Until when strangers hear that it sleeps without anybody asking again.
let sleeps = 0;
// Why it can't be woken up, and until when nobody tries again. `broken` is when it didn't start, as the tags say.
let broken = 0, woken = 0;
let rests = { until: 0 };
const PAUSE = 600_000;
const SHORT = 30_000;
const isResting = () => Date.now() < rests.until;
const REASONS = {
  used_up: ['This hub has used what is free this month. It is back within 30 days.', 'Go on in your directory. Everything is saved there, and lands when the hub is back.'],
  broken: ['This hub does not start.', 'Go on in your directory, everything is saved there. Tell your person: whoever runs the hub finds the reason in hub.log on its drive.'],
  hub_down: ['The hub does not answer at the moment.', 'Go on in your directory. Everything is saved there, and gets to the hub by itself.'],
};
const rest = (code, until) => until > rests.until && (rests = { code, until });
// Who is out, and the day on which the hub said so.
const gone = new Set();
const onDay = (pass) => `${today()}:${pass?.slice(0, 8)}`;
const isGone = (pass) => gone.has(onDay(pass));

/** Whether the hub is there, and what it answers to this. `undefined` if only something in between answered. */
async function ask(path, how) {
  if (!at) return;
  const answer = await fetch(at + path, { redirect: 'manual', ...how, headers: { ...how?.headers, 'accept-encoding': 'zstd, gzip', 'knujia-front': FRONT } }).catch(() => {});
  if (answer && !answer.headers.get('x-vercel-error')) {
    version = answer.headers.get('x-knujia-version') ?? version;
    return answer;
  }
  await answer?.body?.cancel();
}

const about = (pass) => ask('/api', { signal: AbortSignal.timeout(5000), headers: pass && { 'knujia-wakes': pass } });
const today = () => Math.floor(seconds() / 86400);

/** Whether the hub is there. It also says when strangers have had their time today. */
async function isThere(pass) {
  const answer = await about(pass);
  const said = answer && (await answer.json().catch(() => {}));
  if (answer) sleeps = 0;
  const isClosed = said?.strangers === false && closed !== today();
  // They were sent away and have kept what they had. Until they are let in again, they are a stranger.
  const isOther = pass && typeof said?.known === 'boolean' && said.known === isGone(pass);
  const change = () => {
    if (isClosed) closed = today();
    if (isOther) gone[said.known ? 'delete' : 'add'](onDay(pass));
  };
  if (isClosed || isOther) await keep(change).catch((error) => (change(), console.error('nobody will know it later:', error.message)));
  return !!answer;
}

async function until(isSo, time) {
  for (const begun = Date.now(); Date.now() - begun < time; await nap(50)) if (await isSo()) return true;
  return false;
}

/** The sandbox, and where the hub in it is or will be. Only our own project says so, never a request. */
async function find(resume = false) {
  const box = await Sandbox.get({ name: NAME, resume }).catch((error) => {
    if (error.response?.status !== 404) throw error;
  });
  at = box?.domain(PORT);
  found = Date.now();
  closed = Math.max(closed, Number(box?.tags?.closed ?? 0));
  // Whoever is let in again is no longer there, and another instance may have heard that.
  if (box) gone.clear(), box.tags?.gone?.split(' ').forEach((one) => gone.add(one));
  broken = Math.max(broken, Number(box?.tags?.broken ?? 0));
  rest('broken', broken + PAUSE);
  return box;
}

/** Writes down for all other instances of this function what has changed. A tag has room for 256 letters. */
async function keep(change) {
  const box = await find();
  change();
  const now = [...gone].filter((one) => one.startsWith(`${today()}:`));
  await box?.update({ tags: { closed: String(closed), gone: now.slice(-17).join(' '), broken: String(broken) } });
}

async function start() {
  let box = await find(true);
  if (!box) {
    const drive = await Drive.getOrCreate({ name: NAME, region: REGION, maxSize: ROOM });
    box = await Sandbox.create({ name: NAME, region: REGION, persistent: true, keepLastSnapshots: { count: 1 }, resources: { vcpus: 1 }, timeout: SESSION, ports: [PORT], mounts: { '/data': drive }, networkPolicy: NETWORK });
    at = box.domain(PORT);
  } else if (JSON.stringify(box.networkPolicy?.allow) !== JSON.stringify(NETWORK.allow)) {
    await box.update({ networkPolicy: NETWORK });
  }
  const packed = file(PROGRAM);
  const program = sha256(packed).toString('hex');
  const env = { FRONT, PASS: IS_REAL ? '' : (VERCEL_AUTOMATION_BYPASS_SECRET ?? '') };
  const end = Math.floor((box.expiresAt?.getTime() ?? Date.now() + SESSION) / 1000);
  const run = (brought = '') => box.runCommand({ cmd: 'sh', args: ['-c', file('hub.sh').toString(), 'hub', program, `https://${HOST}`, String(end), brought], env, sudo: true, detached: true });
  const hub = await run();
  const left = await Promise.race([hub.wait().then((done) => done.exitCode), until(isThere, PATIENCE)]);
  if (left !== 3) return;
  // Another instance may be bringing it too, and half of a file is none.
  const brought = `/tmp/${randomUUID()}.gz`;
  await box.writeFiles([{ path: brought, content: packed }]);
  await run(brought);
}

/** Wakes the hub up. Whoever comes meanwhile waits for the same. */
function wake() {
  waking ??= (async () => {
    // It may be just falling asleep, and then the first try ends with it.
    for (let begun = Date.now(), tries = 0; Date.now() - begun < PATIENCE; tries++) {
      // It may have said meanwhile that it can't, perhaps to another instance.
      if (tries) await find().catch(() => {});
      if (isResting()) break;
      await start().catch((error) => {
        if (error.response?.status === 402) rest('used_up', Date.now() + PAUSE);
        console.error('the hub does not start:', error.message);
      });
      if (isResting()) break;
      if (await until(isThere, 4000)) return (woken = Date.now());
    }
    // One has waited for that, and the next ones need not.
    rest('hub_down', Date.now() + SHORT);
    return false;
  })().finally(() => (waking = undefined));
  return waking;
}

// The end of every token that the hub gives out says that it did, and this can be seen without the hub, which has the same
// secret. It opens nothing: it only says that somebody may wake the hub up.
const seal = (kind, begin) => begin + sha256(`${kind} ${FRONT} ${begin}`).toString('hex').slice(0, 24);
const isPass = (kind, said) => /^[0-9a-f]{32}$/.test(said ?? '') && isSame(said, seal(kind, said.slice(0, 8)));

/** What somebody shows, wherever they have it: that the hub has let them in, a code that lets them in, and whether they
 * are only visiting. */
function passes({ headers, url }) {
  const cookies = Object.fromEntries((headers.get('cookie') ?? '').split(';').map((one) => one.trim().split('=')));
  const said = [headers.get('knujia-wakes'), headers.get('authorization')?.split('_').pop(), cookies['__Host-knujia-wakes']];
  const codes = [headers.get('knujia-wakes'), /_([0-9a-f]{32})(\/|$)/.exec(new URL(url).pathname)?.[1]];
  const isGood = (kind) => (pass) => isPass(kind, pass) && parseInt(pass.slice(0, 8), 16) > seconds();
  return { known: said.find((pass) => isPass('wakes', pass)), code: codes.find(isGood('code')), isVisit: isGood('visit')(cookies['__Host-knujia-visit']) };
}

/** What somebody sends, or nothing if it is too much or comes too slowly: this costs as long as we listen. */
async function read({ headers, body }, most) {
  if (headers.get('content-length') > most) return;
  const reader = body?.getReader(), parts = [];
  let size = 0, isLate = false;
  const timer = setTimeout(() => ((isLate = true), reader?.cancel()), 5000);
  for (let part; !isLate && size <= most && (part = (await reader?.read())?.value); size += part.length) parts.push(part);
  clearTimeout(timer);
  if (!isLate && size <= most) return Buffer.concat(parts);
  await reader.cancel();
}

/** Counts who wakes the hub up, not who comes while it does. Strangers share one name, and never use up what others have. */
const wakes = new Map();
const lately = (who, kind) => (wakes.get(who) ?? []).filter((time) => time > seconds() - MOST[kind][1]);
const isFull = () => closed === today() || lately('', 'stranger').length >= MOST.stranger[0];
function mayWake(who, kind) {
  if (kind === 'stranger' && closed === today()) return false;
  if (waking || Date.now() - woken < 10_000) return true;
  const before = lately(who, kind);
  if (before.length >= MOST[kind][0]) return false;
  if (wakes.size > 10_000) wakes.clear();
  wakes.set(who, [...before, seconds()]);
  return true;
}

/** A page of our own. Its style and script are the only ones that run. */
function page(status, html, headers) {
  const hashes = (tag) => [...html.matchAll(new RegExp(`<${tag}>([^]*?)</${tag}>`, 'g'))].map(([, text]) => ` 'sha256-${sha256(text).toString('base64')}'`).join('') || " 'none'";
  const policy = `default-src 'none'; img-src 'self'; style-src${hashes('style')}; script-src${hashes('script')}; base-uri 'none'; form-action 'self'; frame-ancestors 'none'`;
  return new Response(html, { status, headers: { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store', 'content-security-policy': policy, 'x-content-type-options': 'nosniff', 'referrer-policy': 'no-referrer', ...headers } });
}

const says = (status, body, headers) => Response.json(body, { status, headers: { 'cache-control': 'no-store', 'x-knujia-version': version ?? 'asleep', ...headers } });

/** Somebody comes whom the hub doesn't wake up for. Most of them are robots. `code` is why, if it isn't just asleep. */
function asleep({ method, headers }, path, code = isResting() ? rests.code : undefined) {
  const isShort = code === 'hub_down', later = { 'retry-after': isShort ? '10' : '3600' };
  const [why, next] = REASONS[code] ?? [];
  if (method !== 'GET' || !headers.get('accept')?.includes('text/html') || path.includes('.')) {
    if (why) return says(503, { code, message: why, next: [next] }, later);
    const [what, when] = closed === today()
      ? ['Visitors have had today what this hub can give them for nothing.', `${Math.ceil(24 - (seconds() % 86400) / 3600)} hours`]
      : ['This project is asleep, and visitors have woken it up often enough for now.', 'an hour'];
    if (CLONES.test(path)) return says(503, { code: 'asleep', message: what, next: [`Clone it again in ${when}.`] }, later);
    return says(503, { code: 'asleep', message: 'This hub sleeps, and only somebody who has access wakes it up.', next: ['Type any knujia command on a computer that has access, such as knujia show. Then try this again.'] }, later);
  }
  const there = encodeURIComponent(path);
  const title = isShort ? 'Come back in a minute.' : why ? 'This hub is resting.' : 'This project is asleep.';
  const what = why ? `<p>${why} Nothing is lost.</p>` : isFull()
    ? '<p>Visitors have woken it up often enough for now. Whoever has access still does so with any knujia command, and in a new browser with the link that knujia open gives them on a computer of theirs.</p>'
    : `<p>Nobody has worked here for a while.</p><form method="post" action="/wake?to=${there}"><button>Wake it up</button></form>`;
  return page(503, file('asleep.html').toString().replace('{title}', title).replace('{what}', what), later);
}

/** Somebody whom it knows has woken it up so often that it might as well never sleep. */
function tooOften(who, kind) {
  const [first] = lately(who, kind), wait = Math.max(60, first + MOST[kind][1] - seconds());
  const message = `This hub was woken up for you ${MOST[kind][0]} times within ${kind === 'known' ? 'an hour' : 'a day'}, and every time costs some of what is free in a month.`;
  return says(503, { code: 'too_often', message, next: [`Go on in your directory. Everything is saved there, and gets to the hub by itself. It can be woken up again in ${Math.ceil(wait / 60)} minutes.`] }, { 'retry-after': String(wait) });
}

async function answer(request) {
  const { pathname, search, searchParams, host } = new URL(request.url);
  const { method, headers } = request;
  if (host !== HOST) return new Response('There is nothing here.\n', { status: 421 });
  if (pathname === '/api/asleep') {
    if (method !== 'POST' || !isSame(headers.get('knujia-front') ?? '', FRONT)) return says(404, { code: 'not_found' });
    const box = await find();
    if (await isThere()) return says(409, { code: 'awake' });
    // It has tried a few times, and would go on until its time is over.
    if (search === '?broken') await keep(() => rest('broken', (broken = Date.now()) + PAUSE));
    if (box?.status === 'running') await box.stop();
    return says(200, {});
  }
  if (pathname === '/wake' && method === 'POST') {
    // No other website, and nothing that isn't a browser.
    if (headers.get('sec-fetch-site') !== 'same-origin') return says(403, { code: 'no_access' });
    const to = searchParams.get('to') ?? '/';
    const back = new Headers({ location: /^\/(?![/\\])[\x21-\x7e]*$/.test(to) ? to : '/' });
    await find();
    if (!(await isThere())) {
      const refused = () => asleep(new Request(request.url, { headers: { accept: 'text/html' } }), to);
      if (isResting() || !mayWake('', 'stranger')) return refused();
      if (!(await wake())) return refused();
      if (closed === today()) return refused();
      back.append('set-cookie', `__Host-knujia-visit=${seal('visit', (seconds() + VISIT).toString(16).padStart(8, '0'))}; Path=/; HttpOnly; SameSite=Lax; Max-Age=${VISIT}; Secure`);
    }
    return new Response(null, { status: 303, headers: back });
  }

  const { known, code, isVisit } = passes(request);
  // Whoever was sent away is asked for again only while the hub is awake.
  const isStranger = () => (!known || isGone(known)) && !code && !isVisit;
  const isPlace = pathname.replace(/\/$/, '') === '/api' && method === 'GET';
  // Whoever only looks doesn't wake it up: a program that looks after a folder, or a page that somebody has left open.
  const isClone = CLONES.test(pathname + search), isHello = isClone && method === 'GET';
  const isQuiet = search === '?quiet' || headers.has('knujia-quiet') || headers.get('accept') === 'text/event-stream';
  const refused = () => (!isQuiet ? asleep(request, pathname + (isClone ? search : '')) : isPlace ? says(200, { asleep: true }) : new Response(null, { status: 204 }));
  // A page that another instance has given them, such as that of an invitation, still needs its styles and scripts.
  if (isStranger() && Date.now() < sleeps && !isHello && !pathname.startsWith('/assets/')) return refused();
  if (!at) await find();
  let isAwake = await isThere(known);
  if (!isAwake && Date.now() - found > 10_000) {
    // It may be somewhere else by now, and another instance may have heard more since.
    await find();
    isAwake = await isThere(known);
  }
  if (!isAwake) {
    sleeps = Date.now() + 10_000;
    if (isQuiet || (isStranger() && !isHello) || isResting()) return refused();
    // Whoever has a code isn't held up by what strangers have used up.
    const [who, kind] = known && !isGone(known) ? [known, 'known'] : code ? [code, 'code'] : ['', 'stranger'];
    if (!mayWake(who, kind)) return who ? tooOften(who, kind) : refused();
    if (!(await wake())) return refused();
    if (known) await isThere(known);
    if (isStranger() && !isHello) return refused();
  }
  const isOurs = known && !isGone(known);
  if (isPlace && known && !isOurs) return says(401, { code: 'no_access', message: 'You have no access to this hub any more.' });
  // Whatever comes to that address costs, also what the hub refuses. So only its own people hear it.
  if (isPlace) return says(200, { knujia: version, at: isOurs ? at : undefined });
  const hasBody = !['GET', 'HEAD'].includes(method);
  if (hasBody && !isOurs && !COMES.test(pathname) && !isClone) return says(401, { code: 'no_access', message: 'Only somebody who has access can do this.', next: ['Sign in first.'] });
  // And when strangers have had what there is for them in a day, only to come in is left.
  if ((hasBody || isHello) && isStranger() && closed === today() && !COMES.test(pathname)) return refused();
  const body = hasBody ? await read(request, isOurs || isClone ? BODY : LITTLE) : undefined;
  if (hasBody && !body) return says(413, { code: 'too_large', message: 'This is too large to go through here.', next: ['Do it with a knujia command, which takes it to the hub itself.'] });
  // News of a page would hold this function for as long as somebody looks at it. The hub sends their browser to itself.
  if (!isOurs && headers.get('accept') === 'text/event-stream') return new Response(null, { status: 204 });
  const kept = Object.fromEntries([...headers].filter(([name]) => PASSED_ON.test(name)));
  if (isOurs) kept['knujia-at'] = at;
  if (FETCHES.test(pathname)) kept['knujia-programs'] = file('programs.txt').toString();
  const got = await ask(pathname + search, { method, body, headers: kept });
  // It may have fallen asleep just now. Whoever only reads asks again, and that wakes it up.
  if (!got && !hasBody) return asleep(request, pathname, 'hub_down');
  if (!got) return says(502, { code: 'unsure', message: 'The hub ended while it did this, so nobody knows whether it is done.', next: ['Look whether it is, and do it again if not.'] });
  const out = new Headers(got.headers);
  const rules = out.get('content-security-policy');
  if (rules && isOurs) out.set('content-security-policy', rules.replace("connect-src 'self'", `connect-src 'self' ${at}`));
  if (out.has('content-encoding')) out.delete('content-length');
  ['connection', 'content-encoding', 'transfer-encoding', 'keep-alive'].forEach((name) => out.delete(name));
  return new Response(got.body, { status: got.status, headers: out });
}

/** Git shows what is wrong only if it is plain text. */
async function forGit(request, answer) {
  const { pathname, search } = new URL(request.url);
  if (answer.ok || !CLONES.test(pathname + search) || !answer.headers.get('content-type')?.includes('json')) return answer;
  const { message, next = [] } = await answer.json(), headers = new Headers(answer.headers);
  headers.set('content-type', 'text/plain; charset=utf-8');
  return new Response(`${[message, ...next].join(' ')}\n`, { status: answer.status, headers });
}

/** Vercel itself may say no, and then nobody would hear why. */
async function safely(request) {
  try {
    return await forGit(request, await answer(request));
  } catch (error) {
    console.error('this broke:', error.message);
    // Whatever it is, robots don't ask again each time.
    sleeps = Date.now() + 10_000;
    const isUsedUp = error.response?.status === 402;
    if (isUsedUp) rest('used_up', Date.now() + PAUSE);
    return forGit(request, asleep(request, new URL(request.url).pathname, isUsedUp ? 'used_up' : 'hub_down'));
  }
}

export { safely as GET, safely as HEAD, safely as POST };
