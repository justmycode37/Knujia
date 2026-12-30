import { fail } from './errors.ts';

/*
 * What every command is for and what it takes. Clients load only this, so they start fast.
 * What the commands do is in handlers.ts.
 */

/** The part of JSON Schema the commands need. */
export type Schema = {
  type: 'string' | 'integer' | 'boolean' | 'array' | 'object';
  description?: string;
  enum?: readonly string[];
  items?: Schema;
  properties?: Record<string, Schema>;
  required?: readonly string[];
};

export type Command = {
  name: string;
  description: string;
  input: Record<string, Schema>;
  required?: readonly string[];
  /** Changes nothing, so an agent may run several at once. */
  reads?: true;
  /** Only for people: agents must not loosen the rules they are checked against. */
  human?: true;
  /** Used by the client itself. Nobody else sees it. */
  internal?: true;
  /** Fields the client fills in. Agents never see them. */
  hidden?: Record<string, Schema>;
};

const text = (description: string): Schema => ({ type: 'string', description });
const list = (description: string): Schema => ({ type: 'array', items: { type: 'string' }, description });
const flag = (description: string): Schema => ({ type: 'boolean', description });
const wait = (what: string): Schema => ({ type: 'integer', description: `Wait up to this many seconds ${what}. 50 is safe, the most is 240.` });

const workspace: Record<string, Schema> = { workspace: { type: 'string' } };
const edits: Schema = { type: 'object' };

const taskFields: Record<string, Schema> = {
  title: text('What to do, in a few words.'),
  spec: text('What the task needs to know: context, constraints, decisions already made.'),
  accept: text('How to tell that it is done.'),
  priority: { type: 'integer', description: 'Higher comes first. The default is 1.' },
  needs: list('Tasks that must land first: ids, or keys from the same call. Only for real dependencies. If an agreed interface is enough, let the tasks run side by side and use promise.'),
  paths: list('Files or directories it will probably change. Used to keep agents apart.'),
};

const TABLE = [
  {
    name: 'start',
    description: 'Get a task and a directory that is ready to work in. With no arguments it takes the best open task, or goes back to the one you are on. Pass task to take a certain one, or title to begin something new. The reply has the spec, what others learned, who works nearby, and any work a previous agent left.',
    input: {
      task: text('Take this task, such as T4.'),
      title: text('Begin new work that has no task yet.'),
      spec: text('With title: details for others.'),
      paths: list('With title: files or directories you expect to change.'),
      wait_s: wait('for a task if none is ready'),
    },
  },
  {
    name: 'plan',
    description: 'Say what you are about to change, before you edit. Agents near those files are told, and you learn their plans. Name functions and signatures, not just goals. Most collisions between agents are avoided here. A new plan replaces your last one.',
    input: {
      paths: list('The files or directories you will change.'),
      text: text('What you will change in them, concretely.'),
      exclusive: flag('Keep others from landing there until you do. Only for work like a big rename.'),
    },
    required: ['paths', 'text'],
    hidden: workspace,
  },
  {
    name: 'save',
    description: 'Save your directory to the hub. The reply says at once whether your edits collide with trunk or with what another agent is writing right now. Saves are cheap, private to your task and can be undone, so save after each meaningful step.',
    input: {
      note: text('Where you are and what comes next. If you stop, the next agent starts from this.'),
      resolved: list('Files without conflict markers whose conflict you have settled.'),
    },
    hidden: { ...workspace, parent: { type: 'string' }, edits, auto: { type: 'boolean' } },
  },
  {
    name: 'sync',
    description: 'Merge the latest trunk into your directory. Conflicts are written into the files, and the reply gives the other side\'s reasons for each.',
    input: {},
    hidden: workspace,
  },
  {
    name: 'land',
    description: 'Finish: put your work on trunk. The hub merges it with everything that landed, runs the project\'s checks on the result, gets a review if the project asks for one, and closes the task. There is nothing to commit, push or rebase. On a conflict your directory is synced, so you can resolve and land again.',
    input: {
      summary: text('What changed, in one line.'),
      why: text('The reason. Whoever merges against this later gets to read it.'),
      rejected: text('Approaches you tried or ruled out, and why. Saves others from repeating them.'),
      closes: flag('false if the task has more to come. The default is true.'),
      wait_s: wait('for the outcome'),
    },
    required: ['summary', 'why'],
    hidden: workspace,
  },
  {
    name: 'undo',
    description: 'Put your directory back to an earlier save. Nothing is lost: you can go forward again too.',
    input: { to: text('A checkpoint such as K12. The default is the save before the last.') },
    hidden: workspace,
  },
  {
    name: 'drop',
    description: 'Give your task back. The next agent gets your saved work and note, unless you discard it.',
    input: { note: text('What you found out, and why you stop.'), discard: flag('Throw the work away, because it was the wrong way to go.') },
    hidden: workspace,
  },
  {
    name: 'revert',
    description: 'Take a landed change back out of trunk and keep everything after it. Its task opens again.',
    input: { change: text('The change, such as C12.'), why: text('What is wrong with it.'), wait_s: wait('for the outcome') },
    required: ['change', 'why'],
  },
  {
    name: 'say',
    description: 'Send a message. Messages arrive with the reader\'s next Knujia call, so keep working instead of waiting, unless you can\'t go on without the answer. Be concrete: name files, functions and signatures. The reader can look at your code with diff ref=<your name>.',
    input: {
      to: text('An agent\'s name. Or a task id (everyone involved in it), a path (whoever works there), "human" or "all".'),
      body: text('The message.'),
      kind: { type: 'string', enum: ['info', 'question', 'request', 'blocker'], description: 'The default is info.' },
      reply_to: text('The message you answer, such as M7.'),
      refs: list('Ids or paths it is about.'),
      wait_s: wait('for a reply'),
    },
    required: ['body'],
  },
  {
    name: 'inbox',
    description: 'Read new messages. They also come with every other reply, so you only need this to wait for one.',
    input: { wait_s: wait('for a message') },
  },
  {
    name: 'promise',
    description: 'Commit to an interface before you have written it, so others can build against it now. Give the exact code that will be in the file, such as a function signature. The hub checks it when you land, and tells everyone who relies on it if you change your mind.',
    input: {
      path: text('The file it will be in.'),
      code: text('The exact code others can rely on.'),
      note: text('What the signature doesn\'t say: units, errors, edge cases, defaults.'),
      to: list('Who should know now: agents, task ids or paths.'),
      replaces: text('A promise of yours that this one changes, such as P3.'),
      withdraw: text('A promise of yours to take back, such as P3.'),
    },
  },
  {
    name: 'status',
    description: 'The project at a glance: who is here and what they are editing, what is landing, what waits for your review, and the tasks.',
    input: { tasks: { type: 'string', enum: ['open', 'all'], description: 'Which tasks to list. The default is open.' } },
    reads: true,
  },
  {
    name: 'task_add',
    description: 'Add one task, or several at once with tasks. Split work so that agents can run side by side: different files, or an agreed interface between them. The same title is never added twice.',
    input: {
      ...taskFields,
      tasks: {
        type: 'array', description: 'Several tasks. Give one a key to refer to it from the needs of another.',
        items: { type: 'object', properties: { key: { type: 'string' }, ...taskFields }, required: ['title'] },
      },
    },
  },
  {
    name: 'task_update',
    description: 'Change a task, close it without code (state "done" and a note with the result), cancel it or open it again. A task closes by itself when its work lands.',
    input: {
      task: text('The task, such as T4.'),
      state: { type: 'string', enum: ['open', 'done', 'cancelled'] },
      note: text('The result, or the reason.'),
      ...taskFields,
    },
    required: ['task'],
  },
  {
    name: 'review_next',
    description: 'Get the next submission that needs a review: the diff, what it was meant to do, and the check results. You never get your own.',
    input: { submission: text('Review this one, such as S5.'), wait_s: wait('for one if none is ready') },
  },
  {
    name: 'review',
    description: 'Give your verdict on a submission. An approval can land it. Asking for changes sends your findings to the author.',
    input: {
      submission: text('Such as S5.'),
      verdict: { type: 'string', enum: ['approve', 'request_changes', 'comment'] },
      body: text('Your overall view.'),
      findings: {
        type: 'array', description: 'Concrete problems.',
        items: { type: 'object', properties: { path: text('File.'), line: { type: 'integer' }, body: text('What breaks, and when.') }, required: ['body'] },
      },
    },
    required: ['submission', 'verdict'],
  },
  {
    name: 'show',
    description: 'Look something up: a task, change, submission, workspace, message, note or promise by its id, an agent by name, or everything known about a path. With path, get that file as it is in the ref, such as another agent\'s unlanded version.',
    input: { ref: text('T4, C6, S5, W3, M7, N8, P9, an agent\'s name, "trunk" or a path.'), path: text('A file to read from that ref.') },
    required: ['ref'],
    reads: true,
  },
  {
    name: 'diff',
    description: 'See edits: yours by default, or those of another agent, a workspace, submission or change.',
    input: { ref: text('An agent\'s name, W3, S5, C6, T4 or C3..C9.'), path: text('Only this file or directory.') },
    hidden: workspace,
    reads: true,
  },
  {
    name: 'history',
    description: 'Find out why the code is the way it is. With path and lines: the changes behind those lines, with their reasons and what was there before. With query: search changes, notes, tasks and messages. With nothing: the latest changes.',
    input: {
      path: text('A file or directory.'), lines: text('Lines of the file, such as 40 or 40-60.'), query: text('Words to search for.'),
      limit: { type: 'integer', description: 'The default is 10.' },
    },
    reads: true,
  },
  {
    name: 'note',
    description: 'Write down something the next agent should know and can\'t see in the code: a decision, a trap, a convention. It is shown to whoever starts work on those paths.',
    input: {
      title: text('The point, in one line.'), body: text('The details, with the reason.'),
      kind: { type: 'string', enum: ['decision', 'gotcha', 'convention', 'howto'] }, paths: list('Where it applies. Leave out for the whole project.'),
      replaces: text('A note this one corrects, such as N3.'),
    },
    required: ['title', 'body'],
  },
  {
    name: 'policy',
    description: 'See or change the project\'s rules: checks, approvals, reviewers, blind_reviews, keep_both, parallel_checks, agent_timeout_min, max_file_mb.',
    input: { set: { type: 'object', description: 'Settings to change.' } },
    human: true,
  },
  { name: 'carry', internal: true, description: '', input: { ...workspace, from: { type: 'string' }, edits }, required: ['workspace', 'from', 'edits'] },
  { name: 'workspace_state', internal: true, description: '', input: workspace, required: ['workspace'] },
  { name: 'import', internal: true, description: '', human: true, input: { changes: { type: 'array', items: { type: 'object' } } }, required: ['changes'] },
  { name: 'trunk', internal: true, description: '', input: {} },
] as const satisfies readonly Command[];

export type CommandName = (typeof TABLE)[number]['name'];

const ALL: readonly Command[] = TABLE;
/** The commands agents and people can use. */
export const COMMANDS = ALL.filter((c) => !c.internal);

export function findCommand(name: string): Command {
  return ALL.find((c) => c.name === name) ?? fail('unknown_command', `There is no command "${name}".`, { status: 404, next: [`Commands: ${COMMANDS.map((c) => c.name).join(', ')}.`] });
}

/** What agents are told a command takes. */
export const publicSchema = (c: Command): Schema => ({ type: 'object', properties: c.input, ...(c.required && { required: c.required }) });

export function checkArgs(c: Command, args: unknown): Record<string, unknown> {
  const schema: Schema = { type: 'object', properties: { ...c.input, ...c.hidden }, required: c.required };
  check(schema, args ?? {}, '');
  // An empty string or null from a model means "not given".
  return Object.fromEntries(Object.entries(args ?? {}).filter(([, v]) => v !== null && v !== ''));
}

function check(schema: Schema, value: unknown, at: string): void {
  const bad = (what: string): never => fail('bad_input', `${at || 'The input'} ${what}.`);
  switch (schema.type) {
    case 'string':
      if (typeof value !== 'string') bad('must be text');
      if (schema.enum && !schema.enum.includes(value as string)) bad(`must be one of: ${schema.enum.join(', ')}`);
      if ((value as string).length > 1_000_000) bad('is too long');
      return;
    case 'integer':
      if (!Number.isSafeInteger(value) || (value as number) < 0) bad('must be a whole number');
      return;
    case 'boolean':
      if (typeof value !== 'boolean') bad('must be true or false');
      return;
    case 'array':
      if (!Array.isArray(value)) bad('must be a list');
      (value as unknown[]).forEach((v, i) => check(schema.items!, v, `${at}[${i}]`));
      return;
    case 'object': {
      if (typeof value !== 'object' || value === null || Array.isArray(value)) bad('must be an object');
      if (!schema.properties) return;
      for (const [key, v] of Object.entries(value as object)) {
        const field = schema.properties[key];
        const name = at ? `${at}.${key}` : key;
        if (!field) fail('bad_input', `There is no field "${name}". Fields: ${Object.keys(schema.properties).join(', ')}.`);
        if (v !== undefined && v !== null) check(field, v, name);
      }
      for (const key of schema.required ?? []) {
        const v = (value as Record<string, unknown>)[key];
        if (v === undefined || v === null || v === '') fail('bad_input', `"${at ? `${at}.${key}` : key}" is missing.`);
      }
    }
  }
}
