# How Knujia is built

One static Rust binary, `knujia`, is everything: the hub, the command line, the MCP server, the website, and the hooks for agent programs. A project is one SQLite file. What it is for stands in [idea.md](idea.md); read that first.

This file has what you can't see in one place of the code. What a function does stands above the function. One sentence is one line here, so that two agents can change two sentences.

## Three rules

1. **Agent-native.** What is it like for the agent: one call instead of three, few tokens, no ceremony, errors that say what to do next. Never a prompt, a pager or an editor.
2. **Nothing is ever lost.** Every edit ends up in the hub or stays on disk. Two versions of a line become a conflict, never a silent choice. That holds after `kill -9` at any moment, with a full disk, with a damaged file.
3. **Nobody waits.** Not for others' checks, reviews or merges, and not for people. The hub does that work, and tells the outcome.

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

A **project** has a **trunk**: one line of **changes** (C12), each with its reason, chained by hashes.
A **task** (T4) says what to do.
A task that a person asked for, or that an agent made out of what a person said (`asked_in`), is a **goal**: it keeps their words (`wish`), and the tasks made while working on it belong to it.
An agent that takes a task gets a **workspace** (W3): a snapshot of its own, based on a version of trunk.
Every save is a **checkpoint** (K9) to go back to.
Landing makes a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk.
**Messages** (M7) go to agents, people, a task, or to a file or directory: then whoever works there gets them, now and later.

A snapshot is a tree of directories, each known by the hash of its entries (`core/objects.rs`), so what didn't change is shared, and skipped when two are compared.

A project has four rules (`core/policy.rs`): `checks`, `approvals`, `agents` (how many the hub keeps at work by itself) and `mirror`. The hub decides everything else.

**What is tested never gets less in silence.** Only people change the checks, but what a check runs is in the files, and whoever can't get through it could take it away there. So the hub notices three things. Something else in the script, the target of the Makefile or the script of package.json that a check runs (`knujia_code::weaker`). A test that is gone or empty: new tests, and tests that say something else, moved, got another name or went together with what they tested, are everyday life. And a check that ran fewer tests than without this work, by what the runner itself prints (`ran` in `crates/checks/src/output.rs`), whatever turned them off, unless that many went with their text. Several works land together only if they run as many more tests as they have written. What stays open: a test that runs many times by itself, or one in a language that Knujia can't read, may stand for one that somebody else turned off in the same moment. Such work needs the yes of one other agent in any project, who reads first what is different, and people read a sentence of the hub about it, whatever the author wrote. If nobody else is there, it lands, and the sentence says so. Who reviews can't take a test away with their own repair. If fewer tests ran and an agent has repaired something in it, it goes back to its author, repair and all: they say what becomes of it, and somebody else says yes. On 15,989 commits of nine public projects the two that read files would have spoken up 228 times, in 1.4 of 100.

It is no proof. A test that still runs but checks less isn't noticed, because that happens in 6 of 100 honest commits. Neither is a test that is turned off where the runner prints no number, such as a plain `go test`.

## The eight words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** without anything gives the best next thing. Or it takes what the agent is about to do, in any words or as an id. What is there already is found by its title, and of something that somebody else has it gives a part that is ready.
  Without a word it looks in this order: unfinished work of one's own, loose edits, a message that wants an answer from this agent, a review that it may give, the best open task (goals first, then what others want first, then far from where others are editing).
  If nothing is there but something may still come, because a task needs what somebody is at, a goal isn't split yet or its own work is in line, it waits. Otherwise the agent is told to stop.
- **save** brings in the newest trunk. Where that collides, both versions are in the file, and the reply says with whose reason. There is no conflict inside a conflict: the next trunk comes in when this one is settled, and what else collides with it goes between the same markers.
- **land** always takes the work, or says why not in a way that can be acted on. If trunk has changed a function since, and the work has begun to call it as it was, nothing collides and it is broken all the same: `land` brings trunk in and says which lines those are. Landing it again as it is goes through. If the checks took no more than 20 seconds the last time, it waits for them and says how it went. An agent that called `start` without anything gets its next thing along with the answer, as from `start`: nearly every landing was followed by that call. It is taken in a transaction of its own, so an agent that is gone by then has taken nothing.
- **undo** without a word goes to the last state that was saved on purpose and is different from now. Of a checkpoint it changes the directory; of a change, trunk.
  Of a path it takes back only the edits there. With `at` the path becomes what it was in a change or a save; from an agent or a submission it gets what they changed there, merged and never copied over, so nobody takes trunk back by accident.
- **task** splits a big task: the parts are what it needs, so it comes up again when all are done. Whoever is on a task, made it, or is a person says what became of it; only a person gives up a goal.
- **say** to a file or directory stays there: `start` gives it to whoever works there later (`known_here`), at most five, the nearest first. An answer that isn't a question takes its place. What is said to a task that somebody is on reaches everyone on its parts, and whoever is free. Whoever has read a single open question to them and says something plain to its asker has answered it, also without `reply_to`. A question between agents is over with the task it was asked about, or during which it was asked.
- **show** finds out by itself what is meant: a function comes with its reasons, its users and who is changing it, an id with its story, and other words are a search through code, changes, tasks and messages. At most about 1,500 tokens; what is left out is counted, with the words to get it. So a difference of any length can be read to its end: `show S5 --path src/a.rs:100-`. *Why* is found by going back through the versions of the file, so nothing is stored for it, and it follows renames and moves. A name or a path that is gone is looked for in the last 1,000 changes, and a commit's hash is the change it became.

A **review** is work like any other: the reviewer gets a workspace with the submission's result, and what it edits there is its repair.
With an approval the repair joins the submission; otherwise the author gets it as a proposal. It is never lost, whatever becomes of the submission.
An approval is for the change that the reviewer has seen. The same files on a newer trunk may be another change, and what the checks find out meanwhile has to be read first.
Nobody hears a verdict before the submission is decided, so reviewers don't influence each other.
The author can't be one under another name the hub gave the same session. That stops a mistake, not a lie: an agent outside the walls can use the person's sign-in. A person's word is enough, and a silent reviewer blocks nobody.

**A person's message** is always answered.
It goes to whoever they name, or who made what it is about; otherwise `start` offers it before reviews and tasks, and after a minute somebody gets it while they work.
One agent at a time has it, and whoever falls silent loses it to the next.
An answer closes it, or a goal made out of it.

**A question to a person** always has `options`. If nobody answers within an hour, the first one counts. If they answer later, that counts.

**What a person gets to read** is refused if it has a path, code or a programmer's word in it, with a hint how to say it. The id of a task becomes its title.
**Proof** is a picture, a clip, a number, or a small page to touch (`knujia guide proof`), shown in a frame without network, storage or access to the page around it.

## What an agent hears

News (messages, outcomes, what is no longer true) rides along with every reply in one field, `news`, at most eight at once: first what a person says, then questions and answers, then the rest.
The client says with its next call which answers arrived (`x-knujia-got`). What wasn't confirmed comes again, after ten seconds.
How things stand with a submission or a task replaces what the reader hasn't heard about it yet.

The hub remembers for every agent which version of which file, and which lines, it has seen (`seen`): what the hub gave it, what it landed itself, and what its program read (the hook reports it).
When `save` brings a new trunk, it hears of a new signature, and of what is gone or moved, if it has read it or begun to call it; of a changed body only if it has looked at just that, or edits it; never of comments, formatting, or private parts of a file that it doesn't edit (`mind.rs`).
Before that it hears only of what its own edits rely on. The rest may change again before it matters.
`near.rs` does the same for work that hasn't landed: two agents in one function, or edits that won't merge. That one calls what the other changes is said once it is on trunk, as nobody ever did anything about it before ([the trial](../bench/trial/MINDS.md)).
Both hear it once, and again only if it gets worse. The first note of the other one comes by itself, later ones along with other news. Silence means: as before.
After `recall`, and when a new conversation begins, the hub forgets what the agent has read and been told, so it hears again what is still so.

## An agent's directory follows its work

This is the heart of the client, and the reason why there is no checkout, stash, branch or rebase.

The hub knows which workspace an agent is on. The directory only holds a snapshot, `tree`, and edits on top of it. With every command that has to do with the directory (`Mark::Desk`) the client sends what it holds, and the hub answers with what it should hold:

```
Request  { args, desk: { workspace, tree, stamp, turn, edits, read } }  + contents of edited files
Response { reply, later, desk: { workspace, tree, files, left_out } }   + contents of files to write
```

1. **Edits first.** They go to the workspace the directory was used for. If that has moved on without the directory (a landing, a crash, a second directory), base `tree`, yours `tree + edits` and the workspace are merged.
2. **The command.**
3. **Where the directory should be now**: the agent's current workspace, or trunk if there is none. `files` has every path that differs from what the client sent.

So a command is one round trip, and one command after a crash repairs everything.

**Files never move under an agent's hands.** What the keeper saves by itself while the agent thinks has `stays`: the hub takes in the edits, and the directory stays as it is until the agent itself gives a command. Only a person's folder follows trunk without being asked, as long as nothing in it was edited.

**Where edits belong** when their workspace is over, or there never was one:

| What happened | Where they go |
|---|---|
| The agent has no work | A **loose** workspace: no task, no review, but saved, merged and shown to others like any other |
| Then it starts a new task | The loose edits are the beginning of it |
| It starts or takes up work that has edits of its own | They come along if everything merges cleanly on the newest trunk. Otherwise they wait, and `start` offers them later. Never into a review |
| Its work timed out, nobody took it | The work is alive again, with the edits. What waited loose stays apart |
| Somebody else has taken it meanwhile | The edits stay in the old workspace, and both are told |
| It edits after handing in | They are part of the submission's workspace, and loose when that has landed |
| Another directory still has edits for loose ones that went into a task | Into that task too, or the same lines would be there twice |
| It has gone on to other work, and an old directory or a late save still has edits | A loose workspace of their own, never the work it is on now. The agent is told, and `start` offers it |

**When an answer gets lost** the directory still has the edits that the hub already took in. The client puts a new random `stamp` on the directory with every answer that it put in place, and counts `turn` up with every scan that finds something new. The hub remembers for each agent what came in last under a stamp, and compares the next request with that instead of `tree`. So an agent never collides with itself, and a request that was overtaken by a later one is refused (`overtaken`) instead of turning time back.

**What the client does about errors:** `overtaken`: scan and ask again. `unknown_snapshot`: send everything once with the empty tree. `missing_object`: send the contents of `missing`, and ask again.

Waiting must not keep the directory locked. So a call with a directory never waits: if something may still come, the answer has `later`, and the client asks again without the directory. This call waits up to 50 seconds, and `keep` brings what came into the directory.

If a file changed while the answer was on its way, nothing is written, and the client begins again with a new scan.

Files that can't be stored (more than 64 MB; a path that some systems can't have) stay where they are. The reply says so once (`not_saved`), and `left_out` says what the snapshot has at their place.

A request or an answer carries contents up to 8 MB. What is missing goes with `blobs`, or comes with `fetch`.

## The hub

- **Store.** One connection writes, under a lock, in short transactions. Any number read at the same time. Merges, diffs and checks happen outside the lock; a write then makes sure that what it relied on is still true (`Project::change`).
- **Waiting.** A command never waits. If there is nothing yet, it returns the topics that could change that, and the server calls it again when one of them rings. Claiming happens in the same transaction as looking. What waits costs a connection and no thread.
- **Who is there.** An agent is known from its first call, by its model's nickname and a number, and keeps its name in the same conversation. Whoever types a command in an agent's directory is that agent, unless both have a conversation and it isn't the same one: helpers share the one of their agent. A program that is opened in there goes on as that agent. Whoever is somebody else there acts under their own name, and the answer says so. Whoever says nothing about their conversation may be the person, so the news they see still reach the agent. Every call is a sign of life. When its program ends, the keeper sees that and says so, and ten seconds later its task belongs to the others, who go on from its last edits. Where nobody can know that, half an hour of silence counts, but only while the hub was awake: a closed lid takes nobody's work away.
- **Landing.** One loop per project (`Project::run_line`), and everything it needs is in the database, so it can be killed at any moment. Work in line is merged with trunk and with what is before it, and the longest beginning of the line that passes lands at once. If it fails, halves of it are tried until it is known whose work it is. Whoever lands again after a step (`more`) lines up behind it, with only what is new since then: the step keeps its place, its checks and its review. The second never lands without the first, and if the first goes back, so does what stands on it, in one message. Landing again after anything else replaces it, and what was said about it goes along.
- **Blame.** One pass counts. To be blamed takes two failures of the same snapshot, and a trunk that passes. A check that does both is flaky: nobody is blamed, and mending it becomes a task. If trunk itself fails, repairing it becomes the most urgent task. All that is only so once a check has passed on this computer: the tests of a project that somebody brings may never have worked here, and nobody can help that ([five of them](../bench/guests.md)). A check that measures passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5% worse.
- **Trouble of the computer.** A full disk, no memory, a program that was killed or a sandbox that doesn't start say nothing about the work, so nothing is written down. The line pauses and tries again, later each time, and the person hears it in one sentence (`Project::trouble`), as they do when data are damaged, or no copy or Git has worked for an hour.
- **Given back.** Work that collides, fails or needs changes goes to its author once, with both sides, the output or the words of the reviewer, in the directory where it was made. If that agent is gone, it is a task for the others. Closing or giving back a task leaves its steps in line, and whoever takes it next takes them over. Only cancelling it takes them back. Nobody closes a task as done while edits of their own on it aren't on their way.
- **The crew.** If a person wants something and nobody is there, the hub starts Claude Code, Codex or Antigravity itself. The whole program runs behind one wall (`checks::confine`), with a home in its agent's directory: it sees the person's tools, and nothing else of theirs, of the hub or of other agents. Of the person's sign-in it gets what lets it in for a while, never what renews that (`crew::signin`), so nothing ever has to come back out. When it runs out, the hub asks the person's own program a small question, outside of the walls: that renews it as always, and the agent goes on in its conversation. Antigravity has nothing that is only good for a while, so it gets nothing. Of the person's settings only the model comes along that they have chosen for the program (Claude's `model`, Codex's `model` and `model_reasoning_effort`). If the program refuses it, the agent works with the program's usual one, and the team page says so. `crew::look` compares what should be with what is, with every tick: whoever ends too early goes on in the same conversation, and whoever has nothing to do costs nothing. No program outlives its hub, and the next hub goes on with their conversations.
- **The product.** `Project::preview` gives an address for any state of it. The state itself says how it is started: the line `web:` in `Procfile`, a script `dev` or `start` in `package.json`, or just an `index.html`. It runs as long as somebody looks, under another host name than the site's. What it remembers is in the directory in `DATA`, and outlives every version. Another state than now gets a copy.
- **A hub that ends.** Whoever waits is sent away without an answer and asks the next hub with the same id. The answer to a call is stored in the same transaction as what the call did, so nothing happens twice, and nobody notices a restart.
- **Housekeeping.** Once a day a project is checked as a whole, copied, and cleaned of old answers, checkpoints of more than two weeks, and objects that no row in any table names. So a new table that refers to objects only has to store their hashes. A damaged project says so and leaves the others alone; `knujia restore` puts its copy in place, and so does a button on its page: the copy goes next to it as `projects/<name>.new`, the hub begins again in the same process, and they change places before anybody opens the project.
- **Git.** Every landing goes to the project's repository in `hub/git`, and from there to `mirror`. What people push comes in as work like any other; a newer push replaces one that didn't get through, and one that nobody wants is joined without its contents, or it would come again. A change that came from Git remembers its commit, so the same trunk has the same commits everywhere. Leaving Knujia is `git clone`.
- **Merging** (`core/merge.rs`). By lines first. If that conflicts, had to guess, broke a file that was valid on both sides, or has something twice that both added (Git does that without a word), `code` tries it by meaning. What it can't be sure of is a conflict.

## The walls

A check, the product and every agent that the hub starts run behind the same walls (`checks::confine`): Seatbelt on macOS, Landlock and seccomp on Linux. Without them nothing runs. What is behind them reads the system and the person's tools and writes to its own directory. Closed are the person's home, the hub's data, other agents' directories, and what others left in temporary places.

What stays open:

- The network. A check can send away the code it runs on, and an agent can use its own account.
- Whether a file exists, though not what is in it.
- On macOS, the arguments and variables of the person's other programs: no rule closes those. So nothing secret belongs there.
- On Linux before 6.12, signals to the person's other programs, and for checks the sockets that are files, such as Docker's.

On Linux `/dev/shm` is closed as well, so Python's locks between processes don't work, and Chrome needs `--disable-dev-shm-usage`. Gemini isn't started on a Mac.

## HTTP

Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine when there are no contents. Errors are `Error::to_json` with their status. `Authorization: Bearer <token>`; the hub stores only hashes. A person's token can let agents in; an agent's token can only be that agent. Two names with the same `session` are one author. Every call has an id (`x-knujia-call`).

| | Who | |
|---|---|---|
| `GET /api` | anyone | `{"knujia": version, "pid": …}` |
| `POST /api/join` | person | `{project, name?, model?, client?, session?}` → `{agent, model, token}` |
| `POST /api/projects` | person | `{}` → `{projects}`; `{create}` → `{created}` |
| `POST /api/link` | person | → `{url}`: opening it once signs a browser in: a cookie to look, and a token in the site's storage to do something |
| `POST /api/code` | person | → `{code}`: six digits for another device, good once, for two minutes. After a wrong try everybody waits a second |
| `POST /api/login` | anyone | `{code}` → `{token}`. In a browser it is `/in?code=…` |
| `POST /api/logout` | person | Every other computer and browser of this person has to come in again, and the agents there: → `{signed_out}`. The hub's own computer stays |
| `POST /api/p/<project>/<command>` | agent, person | `Request` → `Response` |
| `POST /api/p/<project>/blobs`, `/fetch` | agent, person | contents → `{}`; `{blobs: [hash]}` → contents |
| `POST /api/p/<project>/gone` | agent | the program it ran in has ended → `{}` |
| `POST /api/here/<command>` | on this computer | `{dir, args, quick}` → `{reply, id}`: the keeper does the round trip for a directory that it watches, so nobody has to look at all files. `no_keeper` means: do it yourself |

## On disk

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

`KNUJIA_HOME` replaces `~/.knujia`.

## What was tried and taken out

*Promises* (code that will exist, so that others can build on it) and *notes*: 24 agents built this program together and used one note and not a single promise. An interface lands first, with a stub behind it (`land` with `more`): a minute later everybody has it in their directory, can compile against it, and hears it when it changes.

*Checks that run ahead*, on work that isn't handed in: they made everybody else's checks slower.

*A line that remembers its merges*: 50 open submissions merge anew in about a second, and a memory can be wrong.

*Fields that always say the same*: how long to wait, whether trunk may come in where it collides, numbers for urgency, keys for tasks of one call. 69 agents filled them in alike, or wrongly, so the hub does it by itself.

## Speed

With 100,000 files, 100,000 changes and 200 agents on a busy laptop, from the start of the process to its end, in the middle: a hook takes 6 to 12 ms, `say` 8, `show` 13, `save` 14, and `land` without checks 45 ([how it was measured](../bench/speed.md)). An empty program takes 4 there, `git status` 1,500, and a merge with Git 3,000. The hub needs 60 MB. A change that makes one of these worse needs a reason.
