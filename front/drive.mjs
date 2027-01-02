// What somebody does with the drive of the hub, from their own computer, signed in to Vercel:
//   cd front && npm ci --ignore-scripts && vercel env run -e production -- node drive.mjs <what>
// first <address>     opens the link for the first person in the browser. Nobody else ever sees it
// keep <directory>    a copy of everything in a new file there, also while the hub works. knujia can be the hub with that anywhere
// bring <file>        puts such a copy on the drive, if there is no hub on it yet
// stop                ends the hub that runs. The next one who comes wakes up a new one. This belongs to a new secret: one that runs
//                     knows only the old one, and until it ends whoever was in with that stays in
import { Drive } from '@vercel/drives';
import { Sandbox } from '@vercel/sandbox';
import { execFileSync } from 'node:child_process';
import { createReadStream, createWriteStream, renameSync, statSync } from 'node:fs';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { createGunzip, createGzip } from 'node:zlib';

const [what, where] = process.argv.slice(2);
const { VERCEL_ENV, VERCEL_AUTOMATION_BYPASS_SECRET: PASS } = process.env;
if (!VERCEL_ENV || (what !== 'stop' && !where) || !['first', 'keep', 'bring', 'stop'].includes(what)) {
  console.error('vercel env run -e production -- node drive.mjs first <address> | keep <directory> | bring <file> | stop');
  process.exit(1);
}
// As in api/hub.mjs.
const name = VERCEL_ENV === 'production' ? 'hub' : 'hub-preview', path = '/home/.knujia/hub';

if (what === 'first') {
  // Nobody is there who could wake it up, so this does it as a visitor.
  const pass = PASS && { 'x-vercel-protection-bypass': PASS };
  const { status } = await fetch(`${where}/wake?to=/`, { method: 'POST', headers: { 'sec-fetch-site': 'same-origin', ...pass }, redirect: 'manual' });
  if (status !== 303) throw new Error(`The hub does not wake up: ${status}.`);
  const box = await Sandbox.get({ name });
  const said = await box.runCommand({ cmd: 'grep', args: ['-o', 'https://[^ ]*/join/[^ ]*', `/data${path}/hub.log`], sudo: true });
  const link = (await said.stdout()).trim().split('\n').pop();
  // The one that somebody has used still stands there.
  const good = link && (await fetch(link, { headers: pass })).status;
  if (!link || good === 410) throw new Error('Somebody is there already.');
  if (good !== 200) throw new Error(`The link can't be looked at: ${good}.`);
  execFileSync(process.platform === 'darwin' ? 'open' : 'xdg-open', [link]);
  console.log('It is open in the browser.');
}
if (what === 'keep') {
  const drive = await Drive.get({ name }), { stream } = await drive.fs.export({ path });
  const to = `${where}/${name}-${new Date().toISOString().slice(0, 16).replace(':', '')}.tar.gz`;
  await pipeline(Readable.fromWeb(stream), createGzip(), createWriteStream(`${to}.part`, { mode: 0o600, flags: 'wx' }));
  // One that ended too early would only be noticed on the day when somebody needs it.
  if (!execFileSync('tar', ['-tzf', `${to}.part`], { encoding: 'utf8', maxBuffer: 2 ** 30 }).includes('hub.db')) throw new Error(`There is no hub in ${to}.part.`);
  renameSync(`${to}.part`, to);
  console.log(to, statSync(to).size);
}
if (what === 'bring') {
  const drive = await Drive.getOrCreate({ name, region: 'fra1', maxSize: 12 * 2 ** 30 });
  const is = await drive.fs.stat(`${path}/hub.db`).catch((error) => { if (error.code !== 'ENOENT') throw error; });
  if (is) throw new Error('There is a hub on this drive already, and it stays as it is.');
  await drive.fs.mkdir(path, { recursive: true });
  console.log(await drive.fs.import(Readable.toWeb(createReadStream(where).pipe(createGunzip())), { path }));
}
if (what === 'stop') {
  const box = await Sandbox.get({ name, resume: false }).catch((error) => { if (error.response?.status !== 404) throw error; });
  if (box?.status === 'running') await box.stop();
  console.log('It sleeps.');
}
