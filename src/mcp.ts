import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { COMMANDS, publicSchema, type Schema } from './commands.ts';
import { fail, KnujiaError } from './errors.ts';
import { GUIDE } from './guide.ts';
import { Project } from './local.ts';
import { render } from './render.ts';
import { VERSION } from './version.ts';

/** Speaks the Model Context Protocol over stdin and stdout, for the agents of one session. */
const PROTOCOLS = ['2025-11-25', '2025-06-18', '2025-03-26', '2024-11-05'];

const AS: Schema = { type: 'string', description: 'Your name, if several agents share this connection.' };
const MODEL: Schema = { type: 'string', description: 'The model you are, such as claude-opus-5-6. Some projects want reviews from a different model.' };

const tools = COMMANDS.filter((c) => !c.human).map((c) => {
  const schema = publicSchema(c);
  return {
    name: c.name, description: c.description,
    inputSchema: { ...schema, properties: { ...schema.properties, ...(c.name === 'start' && { model: MODEL }), as: AS } },
    annotations: { readOnlyHint: !!c.reads, destructiveHint: false, openWorldHint: false },
    // Claude Code hides tools until they are searched for. These are the basics of every task.
    _meta: { 'anthropic/alwaysLoad': true },
  };
});

type Request = { id?: string | number; method: string; params?: Record<string, any> };

class McpServer {
  #project?: Project;
  #ownAgent?: string;
  #client = '';
  /** Stands for this process, when the client doesn't say which session is calling. */
  #session = process.env.CLAUDE_CODE_SESSION_ID ?? randomUUID();
  #joining = new Map<string, Promise<string>>();
  #running = new Map<string | number, AbortController>();

  async handle(m: Request): Promise<unknown> {
    switch (m.method) {
      case 'initialize': {
        this.#client = String(m.params?.clientInfo?.name ?? '');
        const wanted = String(m.params?.protocolVersion);
        return {
          protocolVersion: PROTOCOLS.includes(wanted) ? wanted : PROTOCOLS[0], capabilities: { tools: {} },
          serverInfo: { name: 'knujia', title: 'Knujia', version: VERSION }, instructions: GUIDE,
        };
      }
      case 'ping': return {};
      case 'tools/list': return { tools };
      case 'tools/call': return this.#call(m);
      case 'notifications/cancelled': return void this.#running.get(m.params?.requestId)?.abort();
      default:
        if (m.id === undefined) return undefined;
        throw Object.assign(new Error(`Unknown method ${m.method}`), { rpc: -32601 });
    }
  }

  async #call(m: Request) {
    const stop = new AbortController();
    if (m.id !== undefined) this.#running.set(m.id, stop);
    try {
      const { as, model, ...args } = (m.params?.arguments ?? {}) as Record<string, any>;
      const name = String(m.params?.name);
      if (!tools.some((t) => t.name === name)) fail('unknown_command', `There is no tool "${name}".`);
      const { desk, agent } = await this.#agent(as, model, m.params?._meta);
      const reply = await desk.run(name, args, stop.signal);
      desk.watch();
      const text = render({ ...(name === 'start' && { you: agent }), ...reply });
      const shared = name === 'start' && reply.resumed && !as
        ? '\nIf this is not your work, another agent uses this connection too. Call start with a name of your own in "as".' : '';
      // Nobody waits for the answer to a cancelled call.
      return stop.signal.aborted ? undefined : { content: [{ type: 'text', text: text + shared }] };
    } catch (error) {
      if (stop.signal.aborted) return undefined;
      if (!(error instanceof KnujiaError)) console.error(error);
      const known = error instanceof KnujiaError ? error.toJSON() : { code: 'internal', message: String((error as Error).message ?? error) };
      return { content: [{ type: 'text', text: render({ error: known.message, ...known, message: undefined }) }], isError: true };
    } finally {
      if (m.id !== undefined) this.#running.delete(m.id);
    }
  }

  /** Finds out who is calling, and lets new agents in. */
  async #agent(as: string | undefined, model: string | undefined, meta: Record<string, any> | undefined) {
    if (!this.#project) {
      const found = Project.find(process.env.CLAUDE_PROJECT_DIR ?? process.cwd());
      this.#project = found.project;
      this.#ownAgent = found.agent;
    }
    const project = this.#project;
    // Codex says which thread is calling and what model it runs.
    const turn = meta?.['x-codex-turn-metadata'] as { thread_id?: string; model?: string } | undefined;
    const session = turn?.thread_id ?? this.#session;
    const about = { model: model ?? turn?.model, client: this.#client };
    const join = async (name: string | undefined) => {
      const key = name ?? session;
      let joining = this.#joining.get(key);
      if (!joining) {
        joining = project.agent({ name, ...about }).then((a) => {
          if (!as) project.rememberSession(session, a.name);
          return a.name;
        });
        this.#joining.set(key, joining);
        joining.catch(() => this.#joining.delete(key));
      }
      return (await project.agent({ name: await joining })).desk;
    };
    const desk = await join(as ?? this.#ownAgent ?? project.sessionAgent(session));
    return { desk, agent: desk.name };
  }

  close() {
    this.#project?.close();
  }
}

export async function serveMcp() {
  const server = new McpServer();
  const send = (message: object) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
  const lines = createInterface({ input: process.stdin });
  const open = new Set<Promise<void>>();
  lines.on('line', (line) => {
    if (!line.trim()) return;
    let m: Request;
    try {
      m = JSON.parse(line) as Request;
    } catch {
      return void send({ id: null, error: { code: -32700, message: 'That is not JSON.' } });
    }
    const done = server.handle(m).then(
      (result) => {
        if (m.id !== undefined && result !== undefined) send({ id: m.id, result });
      },
      (error: Error & { rpc?: number }) => {
        if (m.id !== undefined) send({ id: m.id, error: { code: error.rpc ?? -32603, message: error.message } });
      },
    ).finally(() => open.delete(done));
    open.add(done);
  });
  await new Promise((resolve) => lines.on('close', resolve));
  await Promise.all(open);
  server.close();
}
