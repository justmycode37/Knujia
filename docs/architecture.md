# How Knujia is built

One static Rust binary, `knujia`, is everything: the hub, the command line, the MCP server, the website, and the hooks for agent programs. An installation is one file. A project is one SQLite file.

What it is for, and why it is like this, stands in [idea.md](idea.md). Read that first. The TypeScript in `src/` is the first version: a description of how things behave and what can go wrong, with its tests in `test/`. Where it differs from `idea.md` and from this file, they count. It goes away when the Rust version can do everything.

## Three rules

1. **Agent-native.** For every feature the first question is what it is like for the agent: one call instead of three, few tokens, no ceremony, errors that say what to do next, functions instead of line numbers. Never a prompt, a pager or an editor.
2. **Nothing is ever lost.** Every edit an agent makes ends up in the hub or stays on disk. Two versions of a line become a conflict, never a silent choice. `kill -9` at any moment, a full disk, a damaged file: afterwards everything is there.
3. **Nobody waits.** Not for other agents' checks, reviews or merges, and not for people. The hub does that work, and tells the outcome.

And the test for everything, from a command to a line in a reply: what happens if it isn't there? If nothing, it goes.

## The crates

```
core      what everyone shares: ids, errors, replies, snapshots, diff, merge, the wire format, and
          commands.rs, the one table of all commands. No disk, no network.
code      understands code: the functions in a file, what changed in them, does it parse, merging by meaning
folder    a directory on disk that holds a snapshot and knows what was edited in it
checks    runs a project's commands on a snapshot, in a sandbox: checks, measurements, the product itself
hub       the store, the commands, landing, reviews, what the website shows, the HTTP server
git       in from Git, out to Git
client    an agent's side: its directory, the connection, which hub, which agent, the keeper
site      the website for people
knujia    the binary: command line, MCP server, hooks, setup
```

`core` ← `code`, `folder`, `git` ← `checks` ← `hub` ← `site`; `core`, `folder` ← `client`; all ← `knujia`. Never the other way round.

## The model

A **project** has a **trunk**: one line of **changes** (C12), each with its reason, chained by hashes. A **task** (T4) says what to do; a task that a person asked for is a **goal**, and the tasks made while working on it belong to it. An agent that takes one gets a **workspace** (W3): a snapshot of its own, based on a version of trunk. Every save is a **checkpoint** (K9) to go back to. Landing makes a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk. Agents send **messages** (M7), write **notes** (N8) and make **promises** (P2): code that will exist, so others can build on it now.

A snapshot is a tree of directories, each known by the hash of its entries (`core/objects.rs`). A directory that didn't change is shared, and skipped when two snapshots are compared.

A **review** is work like any other: the reviewer gets a workspace that starts from the submission's result, merged with trunk. What it edits there is its fix. With an approval the fix joins the submission, which is checked again, and the author hears what was changed. With "changes" the author gets the fix as a proposal.

## The ten words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** looks in this order: unfinished work of one's own (a landing that failed or collided comes first), loose edits that wait, a message that wants an answer from this agent, a review that it may give, the best open task: goals and what they need first, then by priority, far from where others are editing. If nothing is there it waits, and wakes up for any of these.
- **save** brings in the newest trunk by itself when it merges cleanly and parses. If not, it says what collides and with whose reason, and changes nothing unless `merge` is set. As long as marked conflicts aren't settled it brings in nothing more: no conflict inside a conflict. With a `note`, edits that belong to nothing yet become a task. Whoever works near the files and functions that the note names, or that were edited, hears of it.
- **land** always takes the work, or says why not in a way that can be acted on. A conflict without markers (a deleted file, a picture) counts as settled when the agent lands again after it was told.
- **undo** without a word goes to the last state that was saved on purpose and is different from now. Of a checkpoint it changes the directory; of a change, trunk; of a promise, what others rely on.
- **task** splits a big task (`task`, `tasks`): the parts are what it needs, so it comes up again when all of them are done. Given back, a task is offered to the same agent again only when it has changed, or something it needs was finished. Cancelling a goal cancels what is still open under it.
- **show** is one question with many answers. Search looks at the code, changes with their reasons, notes, tasks and messages.
- Files, functions, ids and names of agents in any text (a note, a message, a spec) are recognised and used: to tell those who are concerned, and to link.

A task is a **goal** if a person asked for it with `task`, or an agent makes it out of what a person said (`asked_in: M7`). It keeps their words (`wish`). What a person starts or saves themselves is ordinary work.

News (messages, outcomes, what is no longer true) rides along with every reply in one field, `news`. The client says with its next call which answers arrived (`x-knujia-got`). What wasn't confirmed comes again.

**A person's message** is always answered, by whoever is free first: `start` offers it before any task. A question with `options` that nobody answers within an hour goes on with the first of them, and the person sees that it did.

**What a person will notice** (`people` of `land` and `note`) is refused if it has a path, an id, code or a name with underscores or capitals in the middle in it, with a hint how to say it.

**Proof** is a picture, a clip, a number, or a small page to touch: an HTML file of up to 100 KB that shows the thing itself with a few parts from the kit (`knujia guide proof`). It is shown in a frame without network, storage or access to the page around it. `before -> after` puts two side by side. The client uploads the files, also from outside the directory.

## What an agent has in its head

The hub remembers for every agent which version of which file, which lines or functions, it has seen: what `show` and `start` gave it, what it edited itself, and what its program read (the hook reports it, `Read` in `wire.rs`). When the agent's directory moves to a newer trunk, or a promise it relies on changes, the hub compares: only what the agent has seen and what is different now is told, as briefly as possible, function by function: `land(ctx, args)` now takes `proof`. When an agent's program has shortened its conversation (`recall`), all of that is forgotten, and it gets a summary of where it was.

## An agent's directory follows its work

This is the heart of the client, and the reason why there is no checkout, stash, branch or rebase.

The hub knows which workspace an agent is on. The directory only holds a snapshot, `tree`, and edits on top of it. With every command that has to do with the directory (`Mark::Desk` in `commands.rs`) the client sends what it holds, and the hub answers with what it should hold:

```
Request  { args, desk: { workspace, tree, stamp, turn, edits, read } }  + contents of edited files
Response { reply, desk: { workspace, tree, files, left_out } }          + contents of files to write
```

The hub does this in order:

1. **Edits first.** They go to the workspace the directory was used for. If that has moved on without the directory (a landing, a crash, a second directory), base `tree`, yours `tree + edits` and the workspace are merged. An edit always has a home, whatever happened, and is never mixed into work it wasn't made for (see below).
2. **The command.**
3. **Where the directory should be now**: the agent's current workspace, or trunk if there is none. `files` has every path that differs from what the client sent.

So a command is one round trip, and one command after a crash repairs everything.

**Where edits belong** when their workspace is over, or there never was one:

| What happened | Where they go |
|---|---|
| The agent has no work | A **loose** workspace: no task, no review, but saved, merged and shown to others like any other |
| Then it starts a new task | The loose edits are the beginning of it |
| It starts or takes up work that has edits of its own | They come along if everything merges cleanly on the newest trunk. Otherwise they wait, and `start` offers them later. Never into a review |
| Its work timed out, nobody took it | The work is alive again, with the edits |
| Somebody else has taken it meanwhile | The edits stay in the old workspace, and both are told |
| It edits after handing in | They are part of the submission's workspace, and loose when that has landed |

**When an answer gets lost** the directory still has the edits that the hub already took in. The client puts a new random `stamp` on the directory with every answer that it put in place, and counts `turn` up with every scan that finds something new. The hub remembers what came in last under a stamp, and compares the next request with that instead of `tree`. So an agent never collides with itself, and a request that was overtaken by a later one is refused (`overtaken`) instead of turning time back.

**What the client does about errors:** `overtaken`: scan and ask again. `unknown_snapshot`: the hub doesn't know `tree` any more, so send everything once with the empty tree. `missing_object`: send the contents of `missing`, and ask again.

A command that waits (`wait_s`) must not keep the directory locked. The client first sends `keep`, then the command without edits, and then `keep` again to bring the directory up to date.

The client never overwrites an edit it hasn't sent. If a file changed while the answer was on its way, nothing is written, and the client begins again with a new scan.

Files that can't be stored (too large, a path that some systems can't have) stay where they are. The reply says so once (`not_saved`), and `left_out` says what the snapshot has at their place, so that they still count as edits.

A person's main folder is a desk like any other. Without edits it follows trunk by itself.

**Contents.** A request carries contents up to 8 MB. If there is more, the client asks `missing` first and sends the rest with `blobs`. An answer carries contents up to 8 MB; what isn't in it the client gets with `fetch`.

## HTTP

Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine when there are no contents. Errors are `Error::to_json` with their status.

| | Who | |
|---|---|---|
| `GET /api` | anyone | `{"knujia": version, "pid": …}` |
| `POST /api/join` | person | `{project, name?, model?, client?, session?}` → `{agent, model, token}` |
| `POST /api/projects` | person | `{}` → `{projects}`; `{create}` → `{created}` |
| `POST /api/p/<project>/<command>` | agent, person | `Request` → `Response` |
| `POST /api/p/<project>/missing` | agent, person | `[hash]` → `[hash]`, those the hub doesn't have |
| `POST /api/p/<project>/blobs` | agent, person | contents → `{}` |
| `POST /api/p/<project>/fetch` | agent, person | `{blobs: [hash]}` → contents. `{from?, to}` → `{files}` with contents: what differs between two snapshots |

`Authorization: Bearer <token>`. The hub stores only hashes of tokens. A person's token can let agents in; an agent's token can only be that agent.

A session (`session`: whatever the agent program calls its conversation) is remembered with the token. Two names with the same session are one author, so they can't review each other.

A command may be sent twice, because an answer got lost. The client gives every call an id (`x-knujia-call`), and the hub answers a repeated one with the first answer: it is stored in the same transaction as what the command did.

## On disk

```
~/.knujia/hub/projects/<name>.db     a project
~/.knujia/hub/hub.db                 tokens
~/.knujia/hub/git/<project>.git/     the project for Git
~/.knujia/hub/slots/<project>/<n>/   where checks and the product run
~/.knujia/hub/hub.log, hub.pid
~/.knujia/credentials.json           a person's token for each hub
<project>/.knujia/config.json        which hub and which project
<project>/.knujia/agents/<name>/     an agent's directory, with a .knujia/ of its own
```

`KNUJIA_HOME` replaces `~/.knujia`.

## The hub

- **Store.** One connection writes, under a lock, in short transactions. Any number of connections read at the same time (WAL). Merges, diffs and checks happen outside the write lock; a write then makes sure that what it relied on is still true (`Project::change`).
- **Waiting.** A command never waits. If there is nothing yet, it returns the topics that could change that (its inbox, a submission, the tasks), and the server calls it again when one of them rings, or gives the answer it has when the time is up. Claiming happens in the same transaction as looking.
- **Who is there.** An agent is known from its first call: its model's nickname and a number (`opus`, `opus-2`) if it doesn't say one, and the same name for the same conversation. Every call is a sign of life; the keeper's only if something was edited. Silence counts only while the hub was awake, so a closed lid takes nobody's work away. `Project::tick()` runs every few seconds: it writes down who was seen, and frees the work of those who are gone.
- **Checks run early.** While an agent writes, the hub already merges its latest save with trunk and runs the checks that its edits touch, whenever a slot is free. The results are kept by snapshot. A failure reaches the agent while it still knows what it did, and when it lands, the answer is usually there.
- **Landing.** One loop per project. Work that is approved is merged into a line, and the longest line that passes the checks lands at once. If a check fails, the hub finds out whose work it is, by halves, and trunk itself is tested before anyone is blamed. Checks and reviews run side by side.
- **Events.** Everything that happens is one row in `events`, and wakes whoever is watching: agents who wait, the site, the mirror.

## Between the crates

Each crate has one owner who decides what it looks like inside. These are the seams. Whoever owns the providing side lands them first, with documentation and as little behind them as compiles, so that the others can build on them the same hour.

**core → code.** `merge::Options.syntax: Option<&dyn Syntax>`: is this text still valid, and can you merge these three versions by meaning? The merge by lines comes first. If it conflicts, or had to guess, `Syntax` gets its try. A merge by lines that went well, but broke a file that was valid on both sides, is a conflict.

**code.** `outline(path, text) -> Vec<Symbol>` (name such as `Queue::next`, kind, lines, signature, first sentence of its comment). `changes(path, before, after) -> Vec<SymbolChange>` (added, removed, new signature, new body). `uses(path, text) -> Vec<Use>` (which names are called or referred to, where). `broken(path, text) -> Option<Broken>`. `holds(path, text, promised) -> bool`: is this promised code in there, whatever the formatting? Unknown languages give nothing, never an error.

**folder.** `Folder::open(root, state_dir)`, `.lock(wait) -> Locked`. `Locked::{tree, workspace, scan, read, put, fill}`: `scan` finds the edits since the snapshot without reading what didn't change, `read` gives exactly the bytes that were hashed, `put` puts a `wire::Move` in place or says which files were edited meanwhile, `fill(source, tree)` brings a directory to a snapshot from a `Source` (for slots).

**checks.** `Slots::new(dir, count, person, closed)`, `.take(source, tree, stop) -> Slot` (a directory at that snapshot, warm from last time: build caches stay), `.spare()` (is there room for work that isn't urgent?). `run(&slot, &check, &stop) -> Outcome`: how it ended, seconds, the telling part of the output, a number if it measures. Commands write only to their slot, and read neither the person's home nor the hub's data. Nothing they start outlives them, or the hub. `NotRun` is nobody's fault, so run it again; a failure on a snapshot that has passed before is a flaky check. `Products::open(source, tree, &preview, &stop, |running| …)` runs the product, and `running.picture()` looks at it.

**git.** One `Mirror` per project, a bare repository that has trunk as commits: `~/.knujia/hub/git/<project>.git`. `.import(from, store, keep)` brings in the history of a path or an address, on the hub's side. `.last()` and `.add(changes, source)` go after every landing and take milliseconds. `.exchange()` talks to the remote, for as long as that takes, and gives a commit that people have pushed; `.incoming(commit, source)` makes it work to land. A change that came from Git has an `Origin`: the hub stores it with the change and hands it back, and that is why the same trunk has the same commits everywhere. Leaving Knujia is `git clone`.

**client.** `Client::find(dir, options)` finds the project, the hub and the agent. `Client::call(command, args) -> Value` is the whole round trip, directory included. `local::{ensure, stop, …}` for a hub on this computer. `Keeper` saves all agent directories of a project while the agents work.

**hub.** `Hub::open(home)`, `hub.call(who, project, Call, desk) -> Answer` is everything HTTP does, without HTTP. `Project::{today, goals, team, outcome}` (`view.rs`) is what the website asks: plain structs, in words for people.

## Performance

Measured in `bench/`. Every command under 5 ms from process start to exit on a project with 100,000 files, a hub that serves 1,000 agents, and storage smaller than a Git pack. A change that makes one of these numbers worse needs a reason.
