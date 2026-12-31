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

A **project** has a **trunk**: one line of **changes** (C12), each with its reason, chained by hashes. A **task** (T4) says what to do; a task that a person asked for is a **goal**, and the tasks made while working on it belong to it. An agent that takes one gets a **workspace** (W3): a snapshot of its own, based on a version of trunk. Every save is a **checkpoint** (K9) to go back to. Landing makes a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk. Agents send **messages** (M7), also to a file or a directory: whoever works there gets them, now and later.

A snapshot is a tree of directories, each known by the hash of its entries (`core/objects.rs`). A directory that didn't change is shared, and skipped when two snapshots are compared.

A **review** is work like any other: the reviewer gets a workspace that starts from the submission's result, merged with trunk. What it edits there is its fix. With an approval the fix joins the submission, which is checked again, and the author hears what was changed. With "changes" the author gets the fix as a proposal. Nobody hears a verdict before the submission is decided, so that reviewers don't influence each other. Who gave it counts: not the author under another name, and where the project wants another model, only that, unless none is here: a team of one model can land too. The word of a person is enough. A silent reviewer blocks nobody: somebody else is asked.

## The eight words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** looks in this order: unfinished work of one's own (a landing that failed or collided comes first), loose edits that wait, a message that wants an answer from this agent, a review that it may give, the best open task: goals and what they need first, then by priority, far from where others are editing. If nothing is there it waits, and wakes up for any of these.
- **save** brings in the newest trunk by itself when it merges cleanly and parses. If not, it says what collides and with whose reason, and changes nothing unless `merge` is set. As long as marked conflicts aren't settled it brings in nothing more: no conflict inside a conflict. With a `note`, edits that belong to nothing yet become a task. Whoever works near the files and functions that the note names, or that were edited, hears of it.
- **land** always takes the work, or says why not in a way that can be acted on. A conflict without markers (a deleted file, a picture) counts as settled when the agent lands again after it was told.
- **undo** without a word goes to the last state that was saved on purpose and is different from now. Of a checkpoint it changes the directory; of a change, trunk.
- **task** splits a big task (`task`, `tasks`): the parts are what it needs, so it comes up again when all of them are done. Given back, a task is offered to the same agent again only when it has changed, or something it needs was finished. Whoever is on a task, made it, or is a person says what became of it; only a person gives up a goal, and that cancels what is still open under it. What a task needs decides when it can be begun, not whether the one who is on it may go on.
- **say** goes to agents, a task, a file, a directory or a function, `person` or `all`. What is said to a file or directory stays there: `start` gives it to whoever works there later (`known_here`), what is nearest first, never more than five. An answer to it that isn't a question takes its place. Questions don't stay. `.` is the whole project.
- **show** finds out by itself what is meant: a function comes with its reasons, its users and who is changing it, a path with what is in it, an id with its story, and other words are a search through code, changes, tasks and messages. An answer has at most about 1,500 tokens; what is left out is counted, with the words to get it. *Why* code is as it is, is found by going back through the versions of its file: most have the function word for word, and only where they don't is the file parsed. So nothing is stored for it, and it follows renames and moves. What files say is shown in a fence that they can't close.
- Files, functions, ids and names of agents in any text (a message, a spec, what is said with a save) are recognised and used: to tell those who are concerned, and to link.

A task is a **goal** if a person asked for it with `task`, or an agent makes it out of what a person said (`asked_in: M7`). It keeps their words (`wish`). What a person starts or saves themselves is ordinary work.

News (messages, outcomes, what is no longer true) rides along with every reply in one field, `news`. The client says with its next call which answers arrived (`x-knujia-got`). What wasn't confirmed comes again, after ten seconds: until then the answer may still be on its way while the same agent makes another call. The same call made again gets the same news again. At most eight come at once, first what a person says, then questions and answers, then the rest. How things stand with a submission or a task replaces what the reader hasn't heard about it yet. News also ends a wait, so two agents who wait for each other both wake up.

**What was tried and taken out.** *Promises* (code that will exist, so that others can build on it) and *notes*: 24 agents built this program together and used one note and not a single promise. An interface lands first, with a stub behind it (`more`): a minute later everybody has it in their directory, can compile against it, and hears it when it changes. What the next one should know and can't see in the code is said to the file or directory it is about.

**A person's message** is always answered. It goes to whoever they name, or who made what it is about, if that one is there. Otherwise `start` offers it before reviews and tasks, and after a minute somebody gets it while they work. One agent at a time has it: whoever falls silent for three minutes, or has read it and not answered within ten, loses it to the next. Nobody can take it from somebody who is there, and whoever has lost it, or got a copy, reads who answers. An answer closes it, or a goal made out of it. If the hub brings in the agents, it wakes one for it, and whoever is asked goes on in the conversation they know it from.

**A question to a person** always has `options`. If nobody answers within an hour, the first one counts (`decided`), the one who asked hears it, and the person sees that it did. If they answer later, that counts.

**What a person gets to read** (`people` of `land`, `say` to a person with its options) is refused if it has a path, an id, code or a name with underscores or capitals in the middle in it, with a hint how to say it.

**Proof** is a picture, a clip, a number, or a small page to touch: an HTML file of up to 200 KB that shows the thing itself with a few parts from the kit (`knujia guide proof`). It is shown in a frame without network, storage or access to the page around it. `before -> after` puts two side by side. The client uploads the files, also from outside the directory.

## What an agent has in its head

The hub remembers for every agent which version of which file, and which lines, it has seen (`seen`): what `show` and `start` gave it, what it landed itself, and what its program read (the hook reports it, `Read` in `wire.rs`). `at` says up to which change it knows trunk there. With every call of the agent itself, what others landed since then is compared, version with version and not directory with directory, so it hears of it at once and not only when its directory moves (`mind.rs`):

- It hears of a new signature, and of what is gone or moved, if it has read it or has begun to call it. Of a changed body only if it has looked at just that, or edits it. Never of comments, formatting, or private parts of a file that it doesn't edit.
- Each thing once: what it was told is remembered as known. `land() takes proof too, was …`, grouped by the change that did it, six lines at most.

`near.rs` does the same for work that hasn't landed: two agents in one function, one calling what the other changes, or edits that won't merge. Both hear it once (`told`), and again only if it gets worse or the signature changes again. All of it goes into the inbox and nowhere else, so no reply says it in two places, and what nobody has heard yet when one of the two has landed is taken back (`near::over`). Silence means: as before.

After `recall` and when a new conversation begins, the hub forgets what the agent has read and been told, so it hears again what is still so. Outlines and merges are worked out once per version (`versions.rs`), outside of the write lock. With 200 agents and 100,000 files a hook takes 0.04 ms, one after an edit or a landing 1 to 2 ms (`cargo test --release -p knujia-hub --test numbers -- --ignored --nocapture`).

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

**Files never move under an agent's hands.** What the keeper saves by itself while the agent thinks has `stays`: the hub takes in the edits, and the directory stays as it is until the agent itself gives a command. Such a save isn't a sign that a silent agent is back either, so it takes no task from anybody. Only a person's folder follows trunk without being asked, as long as nothing in it was edited.

**Who has ended is noticed.** Only the program of an agent starts our tools and hooks, so they know which process that is, and write it down in the directory (`.knujia/desk/program`: number and beginning). The keeper sees when it is gone and tells the hub, also after a restart. An agent that hasn't come back after a minute has lost its task to the others, who go on from its last edits. Where nobody can know that (another computer, a container, a command typed in a shell), it is the long silence that counts.

**Where edits belong** when their workspace is over, or there never was one:

| What happened | Where they go |
|---|---|
| The agent has no work | A **loose** workspace: no task, no review, but saved, merged and shown to others like any other |
| Then it starts a new task | The loose edits are the beginning of it |
| It starts or takes up work that has edits of its own | They come along if everything merges cleanly on the newest trunk. Otherwise they wait, and `start` offers them later. Never into a review |
| Its work timed out, nobody took it | The work is alive again, with the edits. What waited loose stays apart |
| Somebody else has taken it meanwhile | The edits stay in the old workspace, and both are told |
| It edits after handing in | They are part of the submission's workspace, and loose when that has landed |
| It has gone on to other work, and an old directory or a late save still has edits | A loose workspace of their own, never the work it is on now. The agent is told, and `start` offers it |

**When an answer gets lost** the directory still has the edits that the hub already took in. The client puts a new random `stamp` on the directory with every answer that it put in place, and counts `turn` up with every scan that finds something new. The hub remembers for each agent what came in last under a stamp, and compares the next request with that instead of `tree`. So an agent never collides with itself, and a request that was overtaken by a later one is refused (`overtaken`) instead of turning time back.

**What the client does about errors:** `overtaken`: scan and ask again. `unknown_snapshot`: the hub doesn't know `tree` any more, so send everything once with the empty tree. `missing_object`: send the contents of `missing`, and ask again.

A command that waits (`wait_s`) must not keep the directory locked. The client first sends `keep`, then the command without edits, and then `keep` again to bring the directory up to date.

The client never overwrites an edit it hasn't sent. If a file changed while the answer was on its way, nothing is written, and the client begins again with a new scan.

Files that can't be stored (more than 64 MB; a path that some systems can't have) stay where they are. The reply says so once (`not_saved`), and `left_out` says what the snapshot has at their place, so that they still count as edits.

A person's main folder is a desk like any other. Without edits it follows trunk by itself.

**Contents.** A request carries contents up to 8 MB. If there is more, the client sends none, the hub answers with `missing_object` and the list, and the client sends those with `blobs`. An answer carries contents up to 8 MB; what isn't in it the client gets with `fetch`.

## HTTP

Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine when there are no contents. Errors are `Error::to_json` with their status.

| | Who | |
|---|---|---|
| `GET /api` | anyone | `{"knujia": version, "pid": …}` |
| `POST /api/join` | person | `{project, name?, model?, client?, session?}` → `{agent, model, token}` |
| `POST /api/projects` | person | `{}` → `{projects}`; `{create}` → `{created}` |
| `POST /api/link` | person | → `{url}`: opening it once signs a browser in to the site: a cookie to look, and a token in the storage of the site to do something |
| `POST /api/code` | person | → `{code}`: six digits for another device, good once, for two minutes and five tries |
| `POST /api/login` | anyone | `{code}` → `{token}`. In a browser it is `/in?code=…` |
| `POST /api/p/<project>/<command>` | agent, person | `Request` → `Response` |
| `POST /api/p/<project>/blobs` | agent, person | contents → `{}` |
| `POST /api/p/<project>/fetch` | agent, person | `{blobs: [hash]}` → the first of these contents, up to 8 MB and at least one |
| `POST /api/p/<project>/gone` | agent | the program it ran in has ended → `{}` |
| `POST /api/here/<command>` | on this computer | `{dir, args, quick}` → `{reply, id}`. The keeper does the round trip for a directory that it watches, so nobody has to look at all files: `Keeper::answer`. `no_keeper` means: do it yourself |

`Authorization: Bearer <token>`. The hub stores only hashes of tokens. A person's token can let agents in; an agent's token can only be that agent.

A session (`session`: whatever the agent program calls its conversation) is remembered with the token. Two names with the same session are one author, so they can't review each other.

A command may be sent twice, because an answer got lost. The client gives every call an id (`x-knujia-call`), and the hub answers a repeated one with the first answer: it is stored in the same transaction as what the command did.

## On disk

```
~/.knujia/hub/projects/<name>.db     a project
~/.knujia/hub/projects/<name>.index  which words are where, for show. Can be deleted at any time
~/.knujia/hub/hub.db                 tokens
~/.knujia/hub/git/<project>.git/     the project for Git
~/.knujia/hub/slots/<project>/<n>/   where checks and the product run
~/.knujia/hub/previews/<project>/    where the product runs for people who look at it
~/.knujia/hub/backups/                a copy of each project, a day old at most, and of hub.db
~/.knujia/hub/damaged/                what restore replaced
~/.knujia/hub/hub.log, hub.pid        the hub is whoever has hub.pid locked
~/.knujia/credentials.json           a person's token for each hub
<project>/.knujia/config.json        which hub and which project
<project>/.knujia/agents/<name>/     an agent's directory, with a .knujia/ of its own
```

`KNUJIA_HOME` replaces `~/.knujia`.

## The hub

- **Store.** One connection writes, under a lock, in short transactions. Any number of connections read at the same time (WAL). Merges, diffs and checks happen outside the write lock; a write then makes sure that what it relied on is still true (`Project::change`).
- **Search.** An FTS5 index without texts says which files, changes, tasks and messages have a word, or define a name. It is brought up to date by `tick` and by `show`, never by a save or a landing. What an agent reads always comes from the snapshot itself, and files that differ from the indexed one are looked at one by one, so everybody finds their own edits at once.
- **Waiting.** A command never waits. If there is nothing yet, it returns the topics that could change that (its inbox, a submission, the tasks), and the server calls it again when one of them rings, or gives the answer it has when the time is up. Claiming happens in the same transaction as looking.
- **Who is there.** An agent is known from its first call: its model's nickname and a number (`opus`, `opus-2`) if it doesn't say one, and the same name for the same conversation. Every call is a sign of life; the keeper's only if something was edited. Silence counts only while the hub was awake, so a closed lid takes nobody's work away. `Project::tick()` runs every few seconds: it writes down who was seen, and frees the work of those who are gone.
- **Landing.** One loop per project (`Project::run_line`), and everything it needs is in the database, so it can be killed at any moment and begins again. If there is nothing to find out, `land` answers with the change. Otherwise the work is in line: merged with trunk and with what is before it, and the longest beginning of the line that passes lands at once. If it fails, halves of it are tried until it is known whose work it is.
- **What merges and is broken all the same.** Somebody lands a function with another signature, or none, while somebody else begins to call it: no line collides, and without a check nobody would know. So `land` compares what trunk has changed since the base of the work with what the work has begun to call (`near::outdated_calls`), brings trunk into the directory and says which lines those are. Landing it again as it is goes through. For work that already waits in line, only the checks look.
- **Blame.** One pass counts. To be blamed takes two failures of the same snapshot, and a trunk that passes. A check that does both is flaky: nobody is blamed, and mending it becomes a task. If trunk itself fails, repairing it becomes the most urgent task, and until then nobody else hears of that failure. A check that measures something passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5% worse.
- **Trouble of the computer.** A full disk, no memory, a program that was killed or a sandbox that doesn't start say nothing about the work, so nothing is written down. The line pauses and tries again with one job, later each time. `Project::trouble()` says it to the person in one sentence, and `land` has it as `held_up`. Only what can't run three times while trunk can is a failure of the work.
- **Given back.** Work that collides, fails or needs changes goes to its author once, with both sides, the output or the words of the reviewer, in the directory where it was made. If there is no agent who could go on with it, it is a task for the others. `detail` of a submission says all of that, and `detail` of a change has `checks`, `numbers`, `reviews`, `merged`, `proof`, `undoes` and `origin` (the commit, if it came from Git).
- **The crew.** If a person wants something and nobody is there, the hub starts Claude Code, Codex or Antigravity itself, with the person's own sign-in. The whole program runs behind one wall, the same for all of them (`checks::confine`), and has a home in its agent's directory: it sees the person's tools and a copy of its own sign-in, and nothing else of theirs, of the hub or of other agents. `crew::look` compares what should be with what is, with every tick: whoever ends too early goes on in the same conversation, whoever has nothing to do costs nothing until there is something, whoever can't go on sleeps and leaves its work to the others. `policy.agents` is how many it keeps at work by itself; bringing somebody in raises it, sending somebody home lowers it. No program outlives its hub, and the next hub resumes their conversations.
- **The product.** `Project::preview` gives an address for any state of it. How it is started says the state itself, so an old one runs as it did then: the line `web:` in `Procfile`, a script `dev` or `start` in `package.json`, or just an `index.html`. It runs as long as somebody looks, and under another host name than the site's, so that it doesn't get its cookie by chance. If it does, it can only look.
- **One process.** What waits costs a connection and no thread. When the hub ends, whoever waits is sent away without an answer and asks the next hub with the same id, so a restart is noticed by nobody. It may be killed at any moment: what it has confirmed is there, and nothing happens twice.
- **Housekeeping.** Once a day a project is checked as a whole, copied, and cleaned: old answers, checkpoints of more than two weeks (never the last one of a workspace, nor one saved on purpose while the work goes on), and objects that no row in any table names. A new table that refers to objects needs nothing else than to store their hashes. A damaged project says so and leaves the others alone; `server::restore` puts its copy in place. Nothing is cleaned or copied when a snapshot that work or trunk stands on is missing, so the last good copy stays.
- **Git.** Every landing goes to the project's repository in `hub/git`, and from there to the remote that the rules name (`policy`, `mirror`). `import` makes the history of a repository the beginning of a project. What people push comes in as work like any other, one push after the other; a newer push replaces one that didn't get through, and one that nobody wants is joined without its contents, or it would come again. If the remote can't be reached for an hour, people hear it (`Project::trouble`), as they do when no copy of the project can be made or its data are damaged.
- **Events.** Everything that happens is one row in `events`, and wakes whoever is watching: agents who wait, the site, the mirror.

## Between the crates

Each crate has one owner who decides what it looks like inside. These are the seams. Whoever owns the providing side lands them first, with documentation and as little behind them as compiles, so that the others can build on them the same hour.

**core → code.** `merge::Options.syntax: Option<&dyn Syntax>`: is this text still valid, and can you merge these three versions by meaning? The merge by lines comes first. If it conflicts, or had to guess, `Syntax` gets its try. A merge by lines that went well, but broke a file that was valid on both sides, is a conflict.

**code.** `outline(path, text) -> Vec<Symbol>` (name such as `Queue::next`, kind, lines, signature, first sentence of its comment, whether other files can use it, and two hashes: of how it is used and of what is inside). Reading code is what takes time, 1 to 20 ms a file, so outlines are kept by version, and everything else compares them: `changes(before, after) -> Vec<SymbolChange>` (added, removed, new signature, new body), `at(outline, line)`, `became(symbol, outline)`: the same symbol in a later version, in whatever file and under whatever name. `uses(path, text) -> Vec<Use>` (which names are called or referred to, where). `broken(path, before, after) -> Option<Broken>`: only what the change broke, as no grammar reads everything that is right. Unknown languages give nothing, never an error.

**folder.** `Folder::open(root, state_dir)`, `.lock(wait) -> Locked`. `Locked::{tree, workspace, scan, read, put, fill}`: `scan` finds the edits since the snapshot without reading what didn't change, `read` gives exactly the bytes that were hashed, `put` puts a `wire::Move` in place or says which files were edited meanwhile, `fill(source, tree)` brings a directory to a snapshot from a `Source` (for slots). With `.beside(other)` the first files, and with `.bring()` what is installed and built, are clones from another directory: on macOS they take no space and keep their times, so a new agent builds nothing again that the person has built.

**checks.** `Slots::new(dir, count, person, closed)`, `.take(source, tree, stop) -> Slot` (a directory at that snapshot, warm from last time: build caches stay), `.spare()` (is there room for work that isn't urgent?). `run(&slot, &check, &stop) -> Outcome`: how it ended, seconds, the telling part of the output, a number if it measures. Commands write only to their slot, and read neither the person's home nor the hub's data. Nothing they start outlives them, or the hub. `NotRun` is nobody's fault, so run it again; a failure on a snapshot that has passed before is a flaky check. `Products::open(source, tree, &preview, &stop, |running| …)` runs the product, and `running.picture()` looks at it.

**git.** One `Mirror` per project, a bare repository that has trunk as commits: `~/.knujia/hub/git/<project>.git`. `.import(from, store, keep)` brings in the history of a path or an address, on the hub's side. `.last()` and `.add(changes, source)` go after every landing and take milliseconds. `.exchange()` talks to the remote, for as long as that takes, and gives a commit that people have pushed; `.incoming(commit, source)` makes it work to land. A change that came from Git has an `Origin`: the hub stores it with the change and hands it back, and that is why the same trunk has the same commits everywhere. Leaving Knujia is `git clone`.

**client.** `Client::find(dir, options)` finds the project, the hub and the agent. `Client::call(command, args) -> Value` is the whole round trip, directory included. `local::{ensure, stop, …}` for a hub on this computer. `Keeper` saves all agent directories of a project while the agents work.

**hub.** `Hub::open(home)`, `hub.call(who, project, Call, desk) -> Answer` is everything HTTP does, without HTTP. `Project::{today, goals, team, outcome}` (`view.rs`) is what the website asks: plain structs, in words for people.

## Performance

Measured in `bench/`. Every command under 5 ms from process start to exit on a project with 100,000 files, any question to `show` under 10 ms in the hub ([bench/show.md](../bench/show.md)), a hub that serves 1,000 agents, and storage smaller than a Git pack. A change that makes one of these numbers worse needs a reason.
