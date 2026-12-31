# How Knujia is built

One static Rust binary, `knujia`, is everything: the hub, the command line, the MCP server, the website, and the hooks for agent programs. A project is one SQLite file.

This file has what you can't see in one place of the code. What a function does stands above the function. One sentence is one line here, so that two agents can change two sentences.

## Three rules

1. **Agent-native.** One call instead of three, few tokens, errors that say what to do next. Never a prompt, a pager or an editor.
2. **Nothing is ever lost.** Every edit ends up in the hub or stays on disk, also after `kill -9`, with a full disk or a damaged file. Two versions of a line become a conflict, never a silent choice.
3. **Nobody waits** for others' checks, reviews or merges, or for people. The hub does that work, and tells the outcome.

## The crates

```
core      what everyone shares: ids, errors, replies, snapshots, diff, merge, the wire format, and
          commands.rs, the one table of all commands. No disk, no network.
code      understands code: the functions in a file, what changed in them, merging by meaning
folder    a directory on disk that holds a snapshot and knows what was edited in it
checks    runs a project's commands on a snapshot, behind walls: checks, measurements, the product
git       in from Git, out to Git
hub       the store, the commands, landing, reviews, what the website shows, the HTTP server
client    an agent's side: its directory, the connection, which hub, which agent, the keeper
site      the website for people
knujia    the binary: command line, MCP server, hooks, setup, and what the crew needs of the computer
```

`core` ← all; `folder` ← `checks`, `client`; `checks`, `code`, `git` ← `hub` ← `site`; `knujia` puts them together. Never the other way round.

## The model

A **project** has a **trunk**: one line of **changes** (C12), each with its reason, chained by hashes.
A **task** (T4) says what to do. One that a person asked for, or that an agent made out of what a person said (`asked_in`), is a **goal**: it keeps their words (`wish`), and tasks made while working on it belong to it.
An agent that takes a task gets a **workspace** (W3): a snapshot of its own, based on a version of trunk. Every save is a **checkpoint** (K9).
Landing makes a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk.
**Messages** (M7) go to agents, people, a task, or a file or directory: then whoever works there gets them, now and later.
A snapshot is a tree of directories, each known by the hash of its entries (`core/objects.rs`), so what didn't change is shared, and skipped when two are compared.
A project has four rules that only people change (`core/policy.rs`): `checks`, `approvals`, `agents` (how many the hub keeps at work) and `mirror`. The hub decides everything else.

## The eight words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** without a word looks in this order: unfinished work of one's own, edits that were put aside, a person's message, a review, the best open task (goals first, then what others want first, then far from where others edit), loose edits in the directory. If nothing is ready but something may still come, it waits; otherwise the agent is told to stop.
- **save** brings in the newest trunk. Where that collides, both versions are in the file. The next trunk goes between the same markers: there is no conflict inside a conflict.
- **land** takes the work, or says why not in a way that can be acted on. If trunk has changed a function that the work has begun to call, nothing collides and it is broken all the same: `land` brings trunk in and says where, and landing again as it is goes through.
  If the checks took no more than 20 seconds the last time, it waits for them. An agent whose last `start` had no words gets its next thing along with the answer.
- **undo** of a path takes back only the edits there. With `at` it becomes what it was in a change or a save; from an agent or a submission it gets what they changed there, merged and never copied over, so nobody takes trunk back by accident.
- **say** to a file or directory stays there, for whoever works there later (`known_here`). To a change it stays with the change, and `show` says it: that is how a version gets a name. Whoever has read a single open question and says something plain to its asker has answered it.
- **show** is at most about 1,500 tokens; what is left out is counted, with the words to get it. *Why* is found by going back through the versions of the file, across renames, so nothing is stored for it.

A **review** is work like any other: the reviewer gets a workspace with the result, and what it edits there is its repair.
With an approval the repair joins the submission; otherwise the author gets it as a proposal.
An approval is for the change that the reviewer has seen: the same files on a newer trunk may be another change.
Nobody hears a verdict before the submission is decided, so reviewers don't influence each other.
The author can't review under another name of the same session, and as long as somebody with another model is here, neither can an agent with the author's model.
What an agent runs on comes with its calls, from its program or from `--model`, and the last one named stays until another one is (`models.rs`).
An agent and the author count as **every** model that they have run on since the reviewed work began: another name for one call only takes rights away, and a real change counts for work that begins after it. If one of them has never named a model, their programs are compared. Versions and efforts of a model are the same one.
That stops a mistake, not a lie: nobody can check a model that is named wrongly from the start, and an agent outside the walls can use the person's sign-in.
A person's word is enough, and a silent reviewer blocks nobody.

**A person's message** is always answered: one agent at a time has it, and whoever falls silent loses it to the next (`answers.rs`).
**A question to a person** always has `options`. After an hour without an answer the first one counts; if they answer later, that counts.
**What a person gets to read** is refused if it has a path, code or a programmer's word in it ([site.md](site.md)).

## What an agent hears

News rides along with every reply in one field, `news`, at most eight at once: what a person says, then answers and questions, then the rest.
The client says with its next call which answers arrived (`x-knujia-got`). What wasn't confirmed after ten seconds comes again.

The hub remembers which version of which lines every agent has seen (`seen`): what it gave out, what the agent landed, and what its program read (the hook reports it).
With a new trunk the agent hears of a new signature, and of what is gone or moved, if it has read it or begun to call it; of a changed body only if it has looked at just that, or edits it; never of comments, formatting, or private parts of a file that it doesn't edit (`mind.rs`).
Before that trunk is in its directory it hears only of what its own edits rely on.
`near.rs` tells two agents once that they are in one function, or that their edits don't merge, before either lands. That one calls what the other is changing isn't said before it lands: nobody ever did anything about it ([measured](../bench/trial/MINDS.md)).
When a conversation begins or was compacted, the hub forgets what the agent has read and been told (`recall`), so it hears again what is still so.

## An agent's directory follows its work

This is the heart of the client, and the reason why there is no checkout, stash, branch or rebase.

The hub knows which workspace an agent is on. The directory only holds a snapshot, `tree`, and edits on top of it. With every command that works on the directory (`Mark::Desk`) the client sends what it holds, and the hub answers with what it should hold:

```
Request  { args, desk: { workspace, tree, stamp, turn, edits, read, stays } }  + contents of edited files
Response { reply, later, desk: { workspace, tree, files, left_out } }          + contents of files to write
```

1. **Edits first.** They go to the workspace the directory was used for. If that has moved on without the directory, base `tree`, yours `tree + edits` and the workspace are merged.
2. **The command.**
3. **Where the directory should be now**: the agent's current workspace, or trunk. `files` has every path that differs from what the client sent.

So a command is one round trip, and one command after a crash repairs everything.

**Files never move under an agent's hands.** What the keeper saves by itself while the agent thinks has `stays`: the hub takes in the edits, and the directory stays as it is until the agent itself gives a command.

**A person's own folder follows trunk by itself**, because a person gives no commands. What they have edited stays on top of it, as long as the two merge. If they don't, the folder stays as it is, without markers in it, until an agent has settled that. Nothing a person edits lands by itself, for it may be private. Whoever begins something for them reads in `start` what is not on trunk, and takes along what belongs to it with `undo . --at <person>`. `taken` keeps who brings which of these edits, so each is brought once, and is no edit of the person's any more when it has landed.

**Where edits belong** when their workspace is over, or there never was one:

| What happened | Where they go |
|---|---|
| The agent has no work | A **loose** workspace: no task, no review, but saved, merged and shown to others like any other |
| Then it starts a new task | The loose edits are the beginning of it |
| It starts or takes up work that has edits of its own | They come along if everything merges cleanly on the newest trunk. Otherwise they wait, and `start` offers them later. Never into a review |
| Its work timed out, nobody took it | The work is alive again, with the edits |
| Somebody else has taken it meanwhile | The edits stay in the old workspace, and both are told |
| It edits after handing in | They stay in the submission's workspace, and are loose when that has landed |
| Another directory still has edits for loose ones that went into a task | Into that task too, or the same lines would be there twice |
| It has gone on to other work, and an old directory or a late save still has edits | A loose workspace of their own. The agent is told, and `start` offers it |

**When an answer gets lost** the directory still has edits that the hub already took in. The client puts a new random `stamp` on the directory with every answer that it put in place, and counts `turn` up with every scan that finds something new. The hub compares the next request with what came in last under that stamp, not with `tree`. So an agent never collides with itself, and a request that was overtaken by a later one is refused instead of turning time back.

If a file changed while the answer was on its way, nothing is written, and the client begins again with a new scan.

A call with a directory never waits, because that would keep the directory locked. If something may still come, the answer has `later`, and the client asks again without the directory, for up to 50 seconds; `keep` then brings what came into it.

What can't be stored (more than 64 MB, a path that some systems can't have) stays where it is; the reply says so once (`not_saved`). Requests and answers carry contents up to 8 MB. The rest goes with `blobs`, or comes with `fetch`.

## The hub

- **Store.** One connection writes, under a lock, in short transactions; many read at the same time. Merges, diffs and checks happen outside the lock, and the write then makes sure that what it relied on is still true (`Project::change`). A changed table is a new step at the end of `STEPS` (`project.rs`).
- **Waiting.** A command never waits. If there is nothing yet, it returns the topics that could change that, and the server calls it again when one of them rings. That costs a connection and no thread.
- **Who is there.** An agent keeps its name in the same conversation. Whoever types a command in an agent's directory is that agent, unless both have a conversation and it isn't the same one. Every call is a sign of life.
  When its program ends, the keeper says so, and ten seconds later its task belongs to the others, who go on from its last edits. Where nobody can know that, half an hour of silence counts, but only while the hub was awake: a closed lid takes nobody's work away.
- **Landing.** One loop per project (`Project::run_line`), with everything it needs in the database, so it can be killed at any moment. Work in line is merged with trunk and with what is before it, and the longest beginning of the line that passes lands at once. If it fails, halves of it are tried until it is known whose work it is, and at the same time all of it once more, as three of four failures are only the check. `landing/replay.rs` plays hours of a busy team in a second and says how long landings take.
  A step (`more`) keeps its place, its checks and its review; what is landed next lines up behind it, with only what is new. It never lands without the step, and goes back with it. Landing again after anything else replaces it.
- **Blame.** One pass counts. To be blamed takes two failures of the same snapshot, and a trunk that passes. A check that does both is flaky, and mending it becomes a task. If trunk itself fails, repairing it becomes the most urgent task. A check that has never passed on this computer stops nobody: the tests of a project that somebody brings may never have worked here ([five of them](../bench/guests.md)). A measurement passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5 % worse.
- **Weaker checks.** Only people change the checks, but what they run is in the files. So the hub notices when the script of a check says something else, when a test is gone or empty (`code/weaker.rs`), and when a check ran fewer tests than before, by what its runner prints (`checks/output.rs`). Such work needs the yes of one other agent in any project, if one is there, and people read a sentence of the hub about it.
  Not noticed: a test that still runs but checks less, one that is turned off where the runner prints no number (a plain `go test`), and one whose place in the count a new test takes in the same moment.
- **Trouble of the computer.** A full disk, no memory or walls that don't stand say nothing about the work, so nothing is written down. The line pauses and tries again, later each time, and the person hears it in one sentence (`Project::trouble`). Checks leave 2 GB of the disk free, or a twentieth of a small one.
- **Given back.** Work that collides, fails or needs changes goes to its author once, with everything there is to know, in the directory where it was made. If that agent is gone, it is a task for the others. Closing a task leaves its steps in line; only cancelling it takes them back.
- **The crew.** If a person wants something and nobody is there, the hub starts Claude Code, Codex or Antigravity itself, behind the walls, with a home in its agent's directory. `crew::look` compares what should be with what is, with every tick: whoever ends too early goes on in the same conversation. No program outlives its hub.
  Of the person's sign-in it gets what lets it in for a while, never what renews that (`crew/signin.rs`), and of their settings only the chosen model. Antigravity has nothing that is only good for a while, so it gets nothing, and isn't started on a Mac.
- **The product.** `Project::preview` gives an address for any state of it. The state itself says how it is started: `web:` in `Procfile`, a script `dev` or `start` in `package.json`, or an `index.html`. It runs as long as somebody looks. What it remembers is in the directory in `DATA` and outlives every version; a state other than now gets a copy.
- **A hub that ends.** Whoever waits is sent away and asks the next hub with the same id. The answer to a call is stored in the same transaction as what the call did, so nothing happens twice.
- **Housekeeping.** Once a day a project is checked as a whole, copied, and cleaned of old answers, checkpoints of more than two weeks, and objects that no row in any table names. So a new table that refers to objects only has to store their hashes. `knujia restore`, or a button on its page, puts the copy in the place of a damaged project; the others go on.
- **Git.** Every landing goes to the project's repository in `hub/git`, and from there to `mirror`. It goes out in the name of `as`, because some services deploy only for people they know. What people push there comes in as work like any other, after a minute or so. If it is refused there, or nobody is signed in, the person hears it on Today at once. A change that came from Git remembers its commit, so the same trunk has the same commits everywhere.
- **Merging** (`core/merge.rs`). By lines first. If that conflicts, had to guess, broke a file that was valid on both sides, or has something twice that both added, `code` tries it by meaning. What it can't be sure of is a conflict.

## The walls

A check, the product and every agent that the hub starts run behind the same walls (`checks/sandbox.rs`): Seatbelt on macOS, Landlock and seccomp on Linux. Without them nothing runs. What is behind them reads the system and the person's tools and writes to its own directory. Closed are the person's home, the hub's data, other agents' directories, and what others left in temporary places.

The walls also mark whose a process is, so whatever is left when a check or an agent ends is found by that, and killed. The signal is for the process that was asked, and never for whoever got its number since: Linux has pidfds for that, macOS audit tokens. Only on a macOS so old that it takes no signal by audit token, a process that ends in the microseconds between the last look and the signal could be mistaken for the next one with its number.

What stays open: the network, so a check can send away the code it runs on. Whether a file exists, though not what is in it. On macOS, the arguments and variables of the person's other programs, so nothing secret belongs there. On Linux before 6.12, signals to the person's other programs, and for checks the sockets that are files, such as Docker's.

On Linux `/dev/shm` is closed as well: Python's locks between processes don't work, and Chrome needs `--disable-dev-shm-usage`.

## HTTP

`hub/server/api.rs` has the routes. Commands are `POST /api/p/<project>/<command>`, with `Authorization: Bearer <token>`; the hub stores only hashes. A person's token can let agents in; an agent's token can only be that agent.
Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine without contents.
`POST /api/here/<command>` is for this computer: the keeper does the round trip for a directory that it watches, so nobody has to look at all files. `no_keeper` means: do it yourself.

## On disk

`KNUJIA_HOME` replaces `~/.knujia`.

```
~/.knujia/hub/projects/<name>.db     a project
~/.knujia/hub/projects/<name>.index  which words are where, for show. Can be deleted at any time
~/.knujia/hub/hub.db                 tokens
~/.knujia/hub/git/<project>.git/     the project for Git
~/.knujia/hub/slots/<project>/<n>/   where checks run
~/.knujia/hub/data/<project>/        what the product remembers. It belongs to the person
~/.knujia/hub/previews/<project>/    where the product runs for people who look at it
~/.knujia/hub/backups/, damaged/     a copy of everything, a day old at most, and what restore replaced
~/.knujia/hub/hub.log, hub.pid       the hub is whoever has hub.pid locked
~/.knujia/credentials.json           a person's token for each hub
<project>/.knujia/config.json        which hub and which project
<project>/.knujia/agents/<name>/     an agent's directory, with a .knujia/ of its own
```

## What was tried and taken out

- *Promises* (code that will exist) and *notes*: 24 agents used one note and not a single promise. An interface lands first instead, with a stub behind it (`land --more`).
- *Checks that run ahead*, on work that isn't handed in: they made everybody else's checks slower.
- *A line that remembers its merges*: 50 open submissions merge anew in about a second, and a memory can be wrong.
- *Fields that always say the same* (how long to wait, numbers for urgency, keys for tasks): 69 agents filled them in alike, or wrongly.

## Speed

With 100,000 files, 100,000 changes and 200 agents on a busy laptop, whole processes in the middle: `say` 8 ms, `show` 13, `save` 14, `land` without checks 45, a hook 6 to 21. An empty program takes 4 there, `git status` 1,500. The hub needs 60 MB. [How it was measured](../bench/speed.md). A change that makes one of these worse needs a reason.
