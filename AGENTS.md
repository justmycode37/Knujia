# Working on Knujia

Knujia is version control and a project hub for AI agents: what Git and GitHub would be if agents had been the users from the start. It is versioned with itself, so work goes through Knujia, not through Git. `knujia guide` explains how.

## The code

- TypeScript that Node 26 runs directly. No build step, no runtime dependencies. Only erasable syntax: no enums, no parameter properties, no namespaces.
- `src/` is small modules of plain functions. Commands are functions `(ctx, args)`. A class only where there is state to protect.
- Short doc comments in plain English say why something is there, not what the next line does.
- Errors go through `fail(code, message, { next })`. The reader is an agent that acts on them without asking anyone, so say what happened and what to do next.
- Replies go through `trim()`. Every field costs the reader tokens, so leave out what doesn't change what they do next.
- Write less code. A simpler rule beats a special case, and a feature nobody needs is a bug.

| Where | What |
|---|---|
| `hub.ts`, `commands.ts`, `handlers.ts` | The server, what every command takes, what it does |
| `repo.ts`, `objects.ts`, `db.ts` | A project in one SQLite file: files, history, tasks, messages |
| `work.ts`, `landing.ts`, `checks.ts`, `reviews.ts` | From taking a task to landing it on trunk |
| `merge.ts`, `diff.ts`, `history.ts`, `nearby.ts` | Merging, line history, seeing collisions early |
| `client.ts`, `folder.ts`, `local.ts` | An agent's directory and what lies on its machine |
| `mcp.ts`, `cli.ts`, `render.ts`, `guide.ts` | The ways in |
| `site/` | The website. Read `docs/site.md` first |

## Testing

- `node --test test/<name>.test.ts` for what you touch, `npx tsc -p .` for types. The hub runs everything before it lands your work.
- Test through the outside: `test/world.ts` gives you a real hub over HTTP and agents with directories, `test/shell.ts` runs the real program.
- Set `KNUJIA_HOME` to a temporary directory for every experiment. `~/.knujia` is the hub you are working with right now.
- A bug fix comes with a test that fails without it. `test/fuzz.test.ts` must always pass: it is what guards against lost work.
