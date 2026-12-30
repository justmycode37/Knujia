import { execFile, execFileSync } from 'node:child_process';
import { createServer, type AddressInfo } from 'node:net';
import { join } from 'node:path';
import { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { tempDir } from './world.ts';

export const BIN = fileURLToPath(new URL('../bin/knujia', import.meta.url));

/** Runs the real program with a home and a hub of its own. The environment starts out clean. */
export async function machine() {
  const home = tempDir('home');
  const free = createServer();
  await new Promise<void>((resolve) => free.listen(0, '127.0.0.1', resolve));
  const { port } = free.address() as AddressInfo;
  await new Promise((resolve) => free.close(resolve));
  const env = { PATH: process.env.PATH, HOME: home, KNUJIA_HOME: join(home, 'knujia'), GIT_CONFIG_GLOBAL: '/dev/null', NODE_COMPILE_CACHE: join(home, 'cache') };
  const kn = (cwd: string, args: string[], more: NodeJS.ProcessEnv = {}) => new Promise<{ code: number; out: string; err: string; json: any }>((resolve) => {
    execFile(process.execPath, [BIN, ...args], { cwd, env: { ...env, ...more } }, (error, out, err) => {
      resolve({ code: error ? Number(error.code) : 0, out, err, get json() { return JSON.parse(out); } });
    });
  });
  after(() => void execFileSync(process.execPath, [BIN, 'stop'], { env }));
  return { home, env, hub: `http://127.0.0.1:${port}`, kn };
}
