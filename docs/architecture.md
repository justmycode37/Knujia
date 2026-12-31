# How Knujia is built

One Rust binary, `knujia`, is everything: hub, CLI, MCP server, website, and hooks. Each project is one SQLite file.

One sentence per line so two agents can edit without colliding.

## Three rules

1. **Agent-native.** One call instead of three, few tokens, actionable errors. No prompts, pagers, or editors.
2. **Nothing is ever lost.** Every edit reaches the hub or stays on disk, across `kill -9`, full disks, and damaged files. Disagreements become conflicts, never silent overwrites.
3. **Nobody waits** for others' checks, reviews, merges, or people. The hub runs them and delivers outcomes.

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

`core` ← all; `folder` ← `checks`, `client`; `checks` ← `client`, `hub`; `code`, `git` ← `hub` ← `site`; `knujia` puts them together. Never the other way round.

## The model

A **project** has a **trunk**: one hash-chained line of **changes** (C12), each with its reason.
A **task** (T4) says what to do; one from a person (or `asked_in`) is a **goal** keeping their `wish`, and subtasks made under it belong to it.
Taking a task opens a **workspace** (W3) based on trunk; each save creates a **checkpoint** (K9).
Landing creates a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk.
**Messages** (M7) target agents, people, tasks, changes, or paths (persisting for later editors).
Snapshots are content-addressed directory trees (`core/objects.rs`), sharing unchanged subtrees and skipping them on diff.
Only four rules exist (`core/policy.rs`, people-only): `checks`, `approvals`, `agents`, and `mirror`.

## The eight words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** without a word looks in this order: unfinished work of one's own, edits put aside, a person's message, a review, the best open task (urgent broken-trunk repairs first, then goals, then priority, then fewest nearby editors), loose edits in the directory. If nothing is ready but work may still come, it waits; otherwise the agent stops.
- **save** brings in the newest trunk unless a review is open or a file still has unsettled conflict markers. Where that collides, both versions are in the file.
- **land** submits work or says why not. If trunk changed a function the work newly calls, `land` pulls trunk and reports where; landing again as-is goes through.
  If checks took ≤20 s last time, it waits for them. An agent whose last `start` had no words gets its next work in the reply.
- **undo** of a path reverts local edits there. With `at` it restores a change or checkpoint, or merges edits from an agent or submission (never overwriting trunk).
- **say** to a path persists there (`known_here`). To a change it tags that change for `show`. Saying something plain to the asker of a single open question you read answers it.
- **show** fits in ~5,200 characters (4× for an explicit line range); omitted items are counted with the command to fetch them. *Why* walks file history across renames without storing blame data.

A **review** is work like any other: the reviewer gets a workspace with the result, and what it edits there is its repair.
With an approval the repair joins the submission; otherwise the author gets it as a proposal.
An approval is for the change that the reviewer has seen: the same files on a newer trunk may be another change.
Nobody hears a verdict before the submission is decided, so reviewers don't influence each other.
The author can't review under another name of the same session, and as long as somebody with another model is here, neither can an agent with the author's model.
What an agent runs on comes with its calls, from its program or from `--model`, and the last one named stays until another one is (`models.rs`).
An agent and the author count as **every** model that they have run on since the reviewed work began: another name for one call only takes rights away, and a real change counts for work that begins after it. If nobody here differs from all models of the author, each one needs a yes from somebody who differs from that one, so naming many gets rid of nobody. If one of them has never named a model, their programs are compared. Versions and efforts of a model are the same one.
That stops a mistake, not a lie: nobody can check a model that is named wrongly from the start, and an agent outside the walls can use the person's sign-in.
A person's word is enough, and a silent reviewer blocks nobody.

**A person's message** is always answered: one agent at a time has it, and whoever falls silent loses it to the next (`answers.rs`).
**A question to a person** always has `options`. After an hour without an answer the first one counts; if they answer later, that counts.
**What a person gets to read** is refused if it has a path, code or a programmer's word in it ([site.md](site.md)).

## What an agent hears

Up to eight `news` items ride along with each reply (person first, then answers/questions, then the rest).
The client acknowledges delivered replies on the next call (`x-knujia-got`); unconfirmed news redelivers after 10 seconds.

The hub tracks which lines of which file versions each agent has seen (`seen`, from replies, landings, and hook-reported reads).
On a new trunk, agents hear about changed signatures and removed/moved symbols they read or newly call, and changed bodies only if they read just those lines or edit them—never comments, formatting, or private symbols in files they don't edit (`mind.rs`).
Until trunk is pulled into their directory, they only hear what their own edits rely on.
`near.rs` warns two agents once when they edit the same function or collide; editing a function someone else calls isn't reported before landing ([measured](../bench/trial/MINDS.md)).
On session start or compaction, `recall` clears `seen` and `told` so current facts are delivered again.

## An agent's directory follows its work

This is the heart of the client, and the reason why there is no checkout, stash, branch or rebase.

The hub knows which workspace an agent is on. The directory only holds a snapshot, `tree`, and edits on top of it. With every command that works on the directory (`Mark::Desk`) the client sends what it holds, and the hub answers with what it should hold:

```
Request  { args, model, desk: { workspace, tree, stamp, turn, edits, read, stays } }  + edited file blobs
Response { reply, later, desk: { workspace, tree, files, left_out } }                 + file blobs to write
```

1. **Edits first.** They go to the workspace the directory was used for. If that has moved on without the directory, base `tree`, yours `tree + edits` and the workspace are merged.
2. **The command.**
3. **Where the directory should be now**: the agent's current workspace, or trunk. `files` has every path that differs from what the client sent.

So a command is one round trip, and one command after a crash repairs everything.

**Files never move under an agent's hands.** What the keeper saves by itself while the agent thinks has `stays`: the hub takes in the edits, and the directory stays as it is until the agent itself gives a command.

**A person's own folder follows trunk by itself**, because a person gives no commands. What they have edited stays on top of it, as long as the two merge. If they don't, the folder stays as it is, without markers in it, until an agent has settled that. Nothing a person edits lands by itself, for it may be private. Whoever begins something for them reads in `start` what is not on trunk, and takes along what belongs to it with `undo . --at <person>`. `taken` keeps who brings which of these edits, so each is brought once, and is no edit of the person's any more when it has landed.

**What is private stays on the computer, whatever lands** (`folder/private.rs`). Another `.gitignore` is in every directory a moment after it has landed, and the next look sends what isn't ignored any more. So before a move brings one, the client writes down what was ignored until then, in `.knujia/desk/private`, and leaves that out from then on; whoever works there deletes a line to share it. A `.env`, or a file with a private key, never goes along, unless the project had it already. A new directory gets a copy of what the person's folder ignores, so that the product starts there; one of the crew gets it without the secrets, because its network is open.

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
- **Who is there.** An agent gets its name and directory on its first look into the project (`hook.rs`), or on its first call without hooks, keeping its name within a conversation. Commands run inside an agent's directory act as that agent unless both belong to different sessions. Every command, hook, or new edit seen by the keeper is a sign of life (idle keeper scans are not).
  When its program ends, the keeper notifies the hub; 10 seconds later its task returns to the team from its last edits. Otherwise 30 minutes of hub-awake silence counts: a closed lid takes nobody's work.
- **Landing.** One loop per project (`Project::run_line`), with everything it needs in the database, so it can be killed at any moment. Work in line is merged with trunk and with what is before it, and the longest beginning of the line that passes lands at once. If it fails, halves of it are tried until it is known whose work it is, and at the same time all of it once more, as three of four failures are only the check. `landing/replay.rs` plays hours of a busy team in a second and says how long landings take.
  A step (`more`) keeps its place, its checks and its review; what is landed next lines up behind it, with only what is new. It never lands without the step, and goes back with it. Landing again after anything else replaces it.
- **Blame.** One pass counts. To be blamed takes two failures of the same snapshot, and a trunk that passes. A check that does both is flaky, and mending it becomes a task. If trunk itself fails, repairing it becomes the most urgent task. A check that has never passed on this computer stops nobody: the tests of a project that somebody brings may never have worked here ([five of them](../bench/guests.md)). A measurement passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5 % worse.
- **Weaker checks.** Only people change checks, but what they run is in the files. The hub flags changed or newly shadowed check scripts (e.g. `unittest.py` for `python3 -m unittest`), deleted or emptied tests (`code/weaker.rs`), and drops in runner test counts (`checks/output.rs`). Such work needs one approval from another agent if any is present, and adds a hub notice on the site.
  Not caught: a test that still runs with weaker assertions, runner config hooks (`conftest.py`) that don't lower the count, runners that print no count (plain `go test`), or a removed test offset by a new one in the same landing.
- **Trouble of the computer.** A full disk, no memory or walls that don't stand say nothing about the work, so nothing is written down. The line pauses and tries again, later each time, and the person hears it in one sentence (`Project::trouble`). Checks leave 2 GB of the disk free, or a twentieth of a small one.
- **Given back.** Work that collides, fails or needs changes goes to its author once, with everything there is to know, in the directory where it was made. If that agent is gone, it is a task for the others. Closing a task leaves its steps in line; only cancelling it takes them back.
- **The crew.** If a person wants something and nobody is there, the hub starts Claude Code, Codex or Antigravity itself, behind the walls, with a home in its agent's directory. `crew::look` compares what should be with what is, with every tick: whoever ends too early goes on in the same conversation. No program outlives its hub.
  Of the person's sign-in it gets what lets it in for a while, never what renews that (`crew/signin.rs`), and of their settings only the chosen model. Antigravity has nothing that is only good for a while, so it gets nothing, and isn't started on a Mac.
- **The product.** `Project::preview` gives an address for any state. The state itself says how to start it: `web:` in `Procfile`, `dev`/`start` in `package.json`, Django (`manage.py`) or Flask/FastAPI/Streamlit apps, or `index.html` (also in `public/`). It runs while viewed. Persistent state lives in `DATA`; non-`now` states get a copy.
- **A hub that ends.** Whoever waits is sent away and asks the next hub with the same id. The answer to a call is stored in the same transaction as what the call did, so nothing happens twice.
- **Housekeeping.** Once a day a project is checked as a whole, copied, and cleaned of old answers, checkpoints of more than two weeks, and objects that no row in any table names. So a new table that refers to objects only has to store their hashes. `knujia restore`, or a button on its page, puts the copy in the place of a damaged project; the others go on.
- **Git.** Every landing goes to the project's repository in `hub/git`, and from there to `mirror`. It goes out in the name of `as`, because some services deploy only for people they know. What people push there comes in as work like any other, after a minute or so. If it is refused there, or nobody is signed in, the person hears it on Today at once. A change that came from Git remembers its commit, so the same trunk has the same commits everywhere.
- **Merging** (`core/merge.rs`). By lines first. If that conflicts, had to guess, broke a file that was valid on both sides, or has something twice that both added, `code` tries it by meaning. What it can't be sure of is a conflict.

## The walls

A check, the product and every agent that the hub starts run behind the same walls (`checks/sandbox.rs`): Seatbelt on macOS, Landlock and seccomp on Linux. Without them nothing runs. What is behind them reads the system and the person's tools and writes to its own directory. Closed are the person's home, the hub's data, other agents' directories, what others left in temporary places, terminals and disks.

On macOS the profile names what is allowed, and everything else is refused. That matters most for services: they run outside of the walls and do things for whoever asks, such as writing an app's settings, starting apps or erasing a disk. About ten are left, the ones that compilers, tests and browsers need. So behind the walls there is no simulator, clipboard, keychain, Shortcuts or graphics card, and no WebKit, whose parts the system would start outside. Building with Xcode works, also for the simulator, and so do Chrome, Chromium and Firefox without a window.

Chrome needs the window server, and there macOS lets everything that a terminal has started see the screen, hear the keyboard and type, if the person has let the terminal. So whoever gets the window server starts without these rights (`give_up_rights`); how many windows are open and of which programs can still be seen. Without them macOS would also ask the person again before anybody gets into their Documents, Desktop or Downloads. So an agent of the crew whose project lies there gets no window server, and only a browser that needs none, such as Playwright's Chromium.

A check sees its snapshot, and beside it only what the last check that passed on trunk has left: installs, build caches, downloads. It works in a copy that shares its contents with the original, and that copy is kept only when its snapshot becomes trunk (`checks/slots.rs`). What fails or never lands leaves nothing, or it would decide over everybody's next check. Checks of the same snapshot that run one after the other share a copy.
Where the disk can't make such copies (ext4), each snapshot gets a new home with the downloads of the old one, but ignored files in the project stay, also those of a check that failed. Btrfs and XFS can.

The walls also mark whose a process is, so whatever is left when a check or an agent ends is found by that, and killed. The signal is for the process that was asked, and never for whoever got its number since: Linux has pidfds for that, macOS audit tokens. Only on a macOS so old that it takes no signal by audit token, a process that ends in the microseconds between the last look and the signal could be mistaken for the next one with its number.

What stays open: the network, so a check can send away the code it runs on. Whether a file exists, though not what is in it. On macOS, the arguments and variables of the person's other programs, so nothing secret belongs there. On Linux before 6.12, signals to the person's other programs, and for checks the sockets that are files, such as Docker's.

On Linux `/dev/shm` is closed as well: Python's locks between processes don't work, and Chrome needs `--disable-dev-shm-usage`.

## HTTP

`hub/server/api.rs` has the routes. Commands are `POST /api/p/<project>/<command>`, with `Authorization: Bearer <token>`; the hub stores only hashes. A person's token can let agents in; an agent's token can only be that agent.
When a hub has crashed, its port is free, and what is left of a check could take it and say that it is the hub. So a token goes only to the process that has `hub.pid` locked (`local::is_with_hub`), and a hub ends what the last one has left behind before it listens. It listens at `127.0.0.1` and `[::1]` too, whatever `--host` says.
Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine without contents.
`POST /api/here/<command>` is for this computer: the keeper does the round trip for a directory that it watches, so nobody has to look at all files. `no_keeper` means: do it yourself.

## On disk

`KNUJIA_HOME` replaces `~/.knujia`.

```
~/.knujia/hub/projects/<name>.db     a project
~/.knujia/hub/projects/<name>.index  which words are where, for show. Can be deleted at any time
~/.knujia/hub/hub.db                 tokens
~/.knujia/hub/git/<project>.git/     the project for Git
~/.knujia/hub/slots/<project>/<n>/   where checks run, and beside it in <n>.kept/ what the last one on trunk has left there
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

On C101 with 100,000 files, 100,000 changes, and 200 agents (busy laptop, whole-process medians): `say` 8 ms, `show` 12–13, `save` 14–18, `land` (no checks) 45, hooks 6–21 (empty C binary 4, `git status` 1,509). Hub RSS ~60 MB ([bench/speed.md](../bench/speed.md)). Regressions need a reason.
