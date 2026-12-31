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
checks    runs a project's commands on a snapshot, behind walls: checks and measurements
git       in from Git, out to Git
hub       the store, the commands, landing, reviews, what the website shows, the HTTP server
client    an agent's side: its directory, the connection, which hub, which agent, the keeper
site      the website for people
knujia    the binary: command line, MCP server, hooks, setup
```

`core` ← all; `folder` ← `checks`, `client`; `checks` ← `hub`; `code`, `git` ← `hub` ← `site`; `knujia` puts them together. Never the other way round.

## The model

A **project** has a **trunk**: one hash-chained line of **changes** (C12), each with its reason.
A **task** (T4) says what to do, and anybody may change or close one with a reason, whoever made it. A list that somebody makes while on a task becomes its parts, and it isn't done before they are. Whoever makes one that is there already adds their words to it as a note. An agent without a task that makes exactly one is on it at once; a list is a plan and begins nothing.
Taking a task opens a **workspace** (W3) based on trunk; each save creates a **checkpoint** (K9).
Landing creates a **submission** (S5), which the hub merges, checks, has reviewed, and puts on trunk.
**Messages** (M7) are one chat, which everybody in the project can read. `@name` in the text says for whom one is, `target` what it is about: a task, work in line, a change, a path, or nothing.
Snapshots are content-addressed directory trees (`core/objects.rs`), sharing unchanged subtrees and skipping them on diff.
Only three rules exist (`core/policy.rs`, people-only): `checks`, `approvals`, and `mirror`.

## The eight words

`core/commands.rs` says what each takes. What isn't obvious from there:

- **start** without a word looks in this order: unfinished work of one's own, edits put aside, a review, the best open task (by priority, repairs of a broken trunk before everything, then the fewest nearby editors), loose edits in the directory. If nothing is ready but work may still come, it waits; otherwise the agent stops.
- **save** brings in the newest trunk unless a review is open or a file still has unsettled conflict markers. Where that collides, both versions are in the file.
- **land** submits work or says why not. If trunk changed a function the work newly calls, `land` pulls trunk and reports where; landing again as-is goes through.
  If checks took ≤20 s last time, it waits for them. An agent whose last `start` had no words gets its next work in the reply.
- **undo** of a path reverts local edits there. With `at` it restores a change or checkpoint, or merges edits from an agent or submission (never overwriting trunk). `undo S5` takes that out of the line with all that stands on it, and the edits stay its author's.
- **say** writes in the chat (`talk.rs`; reading it is `chat.rs`). A name in `to` becomes `@name` in the text, so inside there is one way to address somebody, and everybody sees it. What is about a path stays there for whoever comes later (`known_here`), and an answer to it takes its place. What is about work in line is there in `show` of the change that it becomes. Saying something plain to the asker of a single open question you read answers it.
- **show** fits in ~5,200 characters (4× for an explicit line range); omitted items are counted with the command to fetch them. *Why* walks file history across renames without storing blame data.
- **An address** is what one says to `show`, after a project's name: `C12`, `src/queue.rs:120-140`, `src/queue.rs:next` (`show/address.rs`). The answer is the same, except that what it leads to are addresses too, and that nothing is searched for. For whoever isn't in the project it begins with the change that made it public: that one is all there was by then, without its words, and anything before it, or said, or still being done, is as if it weren't there.

A **review** is work like any other: the reviewer gets a workspace with the result, and what it edits there is its repair.
With an approval the repair joins the submission; otherwise the author gets it as a proposal.
**Where a yes is needed, every line that lands was seen by somebody who hasn't written it**: whoever repairs something is one of the authors from then on, so the repair needs a yes of its own. If it needs another review anyway, that one covers it. If not, the author hears in the news what it is and says yes in one call (`review`), and if the author is gone, anybody else who may review does it.
**Anybody may say no**, whatever they run on, also with `review changes S5` and nothing opened before. Who has said it can still say yes as long as what came back is all that its author has, and the work goes on where it stood.
An approval is for the change that the reviewer has seen: the same files on a newer trunk may be another change.
Nobody hears a verdict before the submission is decided, so reviewers don't influence each other.
The author can't review under another name of the same session, and as long as somebody with another model is here, neither can an agent with the author's model.
What an agent runs on comes with its calls, from its program or from `--model`, and the last one named stays until another one is (`models.rs`).
Who may review is decided at the verdict, by what can't change any more (`Judges` in `hub/src/reviews.rs`); opening a review only gives the same answer earlier. The author counts as **every** model that they ran on from the beginning of the work until it was handed in, and a reviewer as every one since the same moment. So another name for one call only takes rights away, and a real change counts for work that begins after it. If nobody here differs from all models of the author, each one needs a yes from somebody who differs from that one, so naming many gets rid of nobody. If one of them has never named a model, their programs are compared. Versions and efforts of a model are the same one.
That stops a mistake, not a lie: nobody can check a model that is named wrongly from the start, and an agent outside the walls can use the person's sign-in.
A person's word is enough, and a silent reviewer blocks nobody.


## What an agent hears

Up to eight `news` items ride along with each reply: what the agent's own person says first, then questions and answers, then what is said to this agent, then the hub, then what is about its task or its files.
**What is for all** comes at most every ten minutes, the newest three in 200 characters each and the rest as a number (`show chat` has all of it), and it wakes nobody who waits. So talk costs an agent the same whether five others write or fifty.
**What an agent is called** (`called.rs`): whoever says no name gets a thing to eat that has the colour of its face, such as Kiwi, and keeps it. Next to it others read its id, which is what it runs on and what it is on: `opus_fix_trunk`. That isn't stored anywhere, so it is true whenever somebody reads it, and `@opus_fix_trunk` reaches Kiwi as long as it fits nobody else who is here. In what was said stands the name, because the id is another one tomorrow.
**Whose word it is** stands in front of every message: `M7 from kim (a person)`, `from Kiwi (opus_fix_trunk)`, `from Fig (neon_login_page, ben's)` if it is the agent of somebody else, and `(your person)` for the agent's own. Of each other person and all of their agents only the newest five come with one call and the rest is a number, so nobody can spend somebody else's tokens. Every later line of a text has a `>`, so no text looks like another message or like the hub (`voices.rs`).
**What names a person** reaches them on the page, and the first of their agents that does something, once (`@kim` in `receipts` until one takes it). An agent that needs its own person asks in their conversation.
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

**Edits always have a place that somebody has named.** What nobody has handed in goes along to whatever its agent begins next: loose edits, and what was edited after the last of a task was handed in. What is in line keeps its own tree. They go only if that comes to the same as staying. If they only fit on top of what is in line, take something out of it again, or during a review, they wait, and `start` says where (`put_aside`), as does a `land` with nothing to land. A storm in `storm.rs` holds this after every step.

**Every computer has one Knujia process, and it looks after all folders there, whatever hub they belong to.** It is the same program as the hub, and on a computer without projects of its own an empty one (9 MB, no processor time). The first command starts it. Commands go to it, and it goes to the project's hub, so a second computer is as good as the hub's: the person's folder follows trunk, edits are saved while an agent thinks, and a hook doesn't look at every file (48 ms instead of 95, with 3000 files and 20 ms to the hub). Each hub has a thread of its own in the keeper, so one that is away holds nobody up; it is asked every five seconds whether it is back, and no directory is locked meanwhile.

**Files never move under an agent's hands.** What the keeper saves by itself while the agent thinks has `stays`: the hub takes in the edits, and the directory stays as it is until the agent itself gives a command.

**A person's own folder follows trunk by itself**, because a person gives no commands. What they have edited stays on top of it, as long as the two merge. If they don't merge with trunk, the folder stays as it is, without markers in it, until an agent has settled that. If they don't merge with what the same person has edited in another folder, what doesn't fit becomes work of its own (`Plan::apart`), both folders go on, and whoever is at work reads of it in `start`. That is over when it has landed, or when somebody who has taken all of it along finishes without it. No folder of a person is ever refused, however a review that was in it has ended. Nothing a person edits lands by itself, for it may be private: they say `land`, or an agent brings it. Whoever begins something for them reads in `start` what is not on trunk, and takes along what belongs to it with `undo . --at W…`. It names the work and not the person, who may be on a review.

**Nothing that only the person has is ever replaced or brought back in their folder.** When a project is made of a Git repository, the folder stays as it is, byte for byte: what Git tracks is what the project has, and what is different from it, or missing, is an edit of the person on top (`desk::place`). Only the folder that it came from says so, and the hub knows that one by its `stamp` until it has heard the answer. In any other folder a missing file just hasn't come yet. Files that Git was told to leave out, as in a sparse checkout, would then count as deleted, so such a folder is refused before anything is written. With submodules or a filter (Git LFS, git-crypt), trunk has what is really in the folder, and nobody is asked to keep GitHub up to date: it would get that in place of what Git has. Later, if something lands in the place of a file that was left out, because it is private, ignored, too large or can't be read, theirs stays. Its name goes into `.knujia/desk/private`, and they hear once that the project has another version. An agent's directory is ours: there such a file goes to `.knujia/desk/kept`.

**What somebody takes along is a fact**: two snapshots, without these edits and with them (`taken.rs`). It never changes, whatever is done with the edits afterwards, and is merged to wherever it is needed, so files may move meanwhile. Which of them some work has is a part of its state, like its files, so going back, taking over and handing in need no rule of their own. Whatever the edits go on in, another task or the work of the next agent, has the same ones, and so does the work they came from, also while they are in a `git stash`: it is over only when they have landed. When it lands, whatever has become of it, it is over: whoever has the same edits starts from a snapshot that has them already (`basis`), the person too. If only a part of it is taken back, two new ones take its place, divided where the edit was made, because nothing collides there. What somebody hasn't settled yet nobody gets from them. As long as somebody has it, nobody else can take it: whoever works on it or has handed it in, and a task that waits for the next one. That goes for the file under another name too, if the person renames it. What an agent left on no task when it went away is taken along the same way.

**A file with secrets is sealed, and still a file like any other** (`core/sealed.rs`). In the snapshot it is a kind of its own, and its content is a text in which `sealed:<which key>:<hex>` stands for each value: `STRIPE_KEY=sealed:…`. So it is merged by name, compared, taken back and kept in the past like everything else, and nobody who looks into the hub can read it. That isn't a promise that the hub can't: whoever takes one over can land code that sends the values away. Opening puts the values back and copies the rest, line by line, so it doesn't depend on the rules for sealing, and a damaged line costs only itself. Sealing goes by what the snapshot had before: an unchanged line keeps its text, with an old key or in the open, so a new key changes no file. Where it isn't certain what is a name and what a value, all of the line is sealed. In the open stand the names, empty values, obvious placeholders, what frameworks build into the page anyway (`VITE_`, `NEXT_PUBLIC_`), and what a comment `# public: PORT` names, if somebody wrote that on this computer. The same value under the same name gives the same text (the nonce is an HMAC of both, as in SIV), or every look at a folder would find a change. The hub takes such a file only if nothing in it can be read that couldn't be read before, and nothing that can be read in the place of a sealed one.

**What is private stays on the computer, whatever lands** (`folder/private.rs`). Another `.gitignore` is in every directory a moment after it has landed, and the next look sends what isn't ignored any more. So before a move brings one, the client writes down what was ignored until then, in `.knujia/desk/private`, and leaves that out from then on; whoever works there deletes a line to share it. A `.env`, a copy of one (`.env~`, `prod.env`), or a file with a private key never goes along, unless the project had it already, and the hub takes it from nobody either (`paths::is_secret`). Not even its hash leaves the computer when an agent reads it: whoever has the hash of a short secret can try them all. A new directory gets a copy of what the person's folder ignores, so that the product starts there. No more than 5000 rules count for a path, or looking would take minutes.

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

**When an answer gets lost** the directory still has edits that the hub already took in. The client puts a new random `stamp` on the directory with every answer that it put in place, and counts `turn` up with every scan that finds something new. The hub compares the next request with what came in last under that stamp, not with `tree`. So an agent never collides with itself, and a request that was overtaken by a later one is refused instead of turning time back. Where a person's edits collide with what came into their work since, and they never got, that work goes back to what their folder has. But not if another folder has edited there since, or if it is so long ago that nobody knows (`desk::as_seen`).

If a file changed while the answer was on its way, nothing is written, and the client begins again with a new scan.

A call with a directory never waits, because that would keep the directory locked. If something may still come, the answer has `later`, and the client asks again without the directory, for up to 50 seconds; `keep` then brings what came into it.

What can't be stored (more than 64 MB, a path that some systems can't have) stays where it is; the reply says so once (`not_saved`). Requests and answers carry contents up to 8 MB. The rest goes with `blobs`, or comes with `fetch`.

A directory that says of itself that it can be made again, with a valid `CACHEDIR.TAG` as cargo, pytest and many others write it, doesn't travel, whatever `.gitignore` says.

So that a directory still runs (`hub/running.rs`), whoever gets another lock file hears what to run, such as `npm install`. And a new directory that has 200 files or more is said once, with its size and what to do if a program makes them.
Where something listens (a `dev`, `start` or `serve` in a `package.json`, a `Procfile`, `manage.py` or a compose file), `start` says ten ports that no other directory on this computer has (`client/ports.rs`), as long as it is there. They stand in `ports.json` in the home of the hub.

## The hub

- **Store.** One connection writes, under a lock, in short transactions; many read at the same time. Merges, diffs and checks happen outside the lock, and the write then makes sure that what it relied on is still true (`Project::change`). A changed table is a new step at the end of `STEPS` (`project.rs`).
- **Waiting.** A command never waits. If there is nothing yet, it returns the topics that could change that, and the server calls it again when one of them rings. That costs a connection and no thread. Whoever looks at their own submission again (`show S12`) while it still waits for the same is answered when something happens, so a loop around it is a call or two.
- **Who is there.** An agent gets its name and directory on its first look into the project (`hook.rs`), or on its first call without hooks, keeping its name within a conversation. A command for the person's folder runs at the same place in the agent's copy or is refused; nothing is written into a `.knujia` below it, except its own. What `sh -c`, `env -C`, a script or a variable does isn't seen, nor what is behind a here-document or a relative name that leads out of the project (`cat ../x`). Commands run inside an agent's directory act as that agent unless both belong to different sessions. Every command, hook, or new edit seen by the keeper is a sign of life (idle keeper scans are not).
  When its program ends, the keeper notifies the hub; 10 seconds later its task returns to the team from its last edits. Otherwise 30 minutes of hub-awake silence counts: a closed lid takes nobody's work.
- **T3 Code** starts the programs without a terminal, and there they need no yes (tried in December 2026). Claude Code has our hooks and tools. Codex has the tools, and trusts a project for good once a thread with full access has begun in it; it skips the hooks. Antigravity only has AGENTS.md, and uses the commands. All of them work in a directory of their own and land, and a thread that goes on is the same agent.
  A Git worktree of the project belongs to it if our files are in it. T3 Code begins one from `origin`, and they are there as soon as the person keeps GitHub up to date. Otherwise the agent works with Git as always, and its work comes in once it is merged there, or is the person's edit once it is merged into their folder.
- **Landing.** One loop per project (`Project::run_line`), with everything it needs in the database, so it can be killed at any moment. Work in line is merged with trunk and with what is before it, and the longest beginning of the line that passes lands at once. If it fails, halves of it are tried until it is known whose work it is, and at the same time all of it once more, as three of four failures are only the check. `landing/replay.rs` plays hours of a busy team in a second and says how long landings take.
  A step (`more`) keeps its place, its checks and its review; what is landed next lines up behind it, with only what is new. It never lands without the step, and goes back with it. Landing again after anything else replaces it.
- **Blame.** One pass counts. To be blamed takes two failures of the same snapshot, and a trunk that passes. A check that does both is flaky, and mending it becomes a task. If trunk itself fails, repairing it becomes the most urgent task. A check that has never passed on this computer stops nobody: the tests of a project that somebody brings may never have worked here ([five of them](../bench/guests.md)). A measurement passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5 % worse.
- **Weaker checks.** Only people change checks, but what they run is in the files. The hub flags changed or newly shadowed check scripts (e.g. `unittest.py` for `python3 -m unittest`), deleted or emptied tests (`code/weaker.rs`), and drops in runner test counts (`checks/output.rs`). Such work needs one approval from another agent if any is present.
  Not caught: a test that still runs with weaker assertions, runner config hooks (`conftest.py`) that don't lower the count, runners that print no count (plain `go test`), or a removed test offset by a new one in the same landing.
- **Trouble of the computer.** A full disk, no memory or walls that don't stand say nothing about the work, so nothing is written down. The line pauses and tries again, later each time, and the person hears it in one sentence (`Project::trouble`). Checks leave 2 GB of the disk free, or a twentieth of a small one.
- **Given back.** Work that collides, fails or needs changes goes to its author once, with everything there is to know, in the directory where it was made. If that agent is gone, it is a task for the others. Closing a task leaves its steps in line; only cancelling it takes them back. What an agent takes back from trunk opens its task again. What a person takes back stays back: the task is over with their words, and only who asks for it by name opens it again. A person does that on the change's page, without a folder and without an agent (`Project::take_back`). If newer work stands on it, or a check needs it, the page says so in one sentence, and whom to ask in the chat.
- **A hub that ends.** Whoever waits is sent away and asks the next hub with the same id. The answer to a call is stored in the same transaction as what the call did, so nothing happens twice.
- **Numbers** (`hub/counts.rs`). A line counts if the files of a change have it more often than before, whatever its spaces, so moving and indenting count nothing. What no person wrote or reads as text counts only as a file: pictures, lock files, what says it is generated, more than 256 KB, and every file of a change with more than 5,000. A change belongs to the day where its author was, which their computer says with every command. Large and old changes are counted in the background. It counts for the person whose agent it was, and never for an author whom only Git knows. What each person has on each day goes to `hub.db` from there, once for the team and once without what was before the project was public, so a list of projects or somebody's year opens none of them. A profile opens at most eight, for the agents in them and for one day that somebody wants to see.
- **Housekeeping.** Once a day a project is checked as a whole, copied, and cleaned of old answers, checkpoints of more than two weeks, and objects that no row in any table names. So a new table that refers to objects only has to store their hashes. `knujia restore`, or a button on its page, puts the copy in the place of a damaged project; the others go on.
- **Git.** Every landing goes to the project's repository in `hub/git`, and from there to `mirror`. It goes out in the name of `as`, because some services deploy only for people they know. What people push there comes in as work like any other, after a minute or so. Whoever takes it out of the line makes a task of it, and only when that is cancelled is it taken back in Git. If it is refused there, or nobody is signed in, the person hears it on Today at once. A change that came from Git remembers its commit, so the same trunk has the same commits everywhere. Where Git changes line endings on the way into a folder (`eol=crlf`), a project has the ones that Git keeps, and so has the folder from then on. A project that comes from Git on the same computer brings its packs along as they are, which costs neither time nor room, and what nobody has in front of them any more is only stored there.
- **Merging** (`core/merge.rs`). By lines first. If that conflicts, had to guess, broke a file that was valid on both sides, or has something twice that both added, `code` tries it by meaning. What it can't be sure of is a conflict.

## The walls

A check runs behind walls (`checks/sandbox.rs`): Seatbelt on macOS, Landlock and seccomp on Linux. Without them nothing runs. What is behind them reads the system and the person's tools and writes to its own directory. Closed are the person's home, the hub's data, agents' directories, what others left in temporary places, the system's logs, terminals and disks.

On macOS the profile names what is allowed, and everything else is refused. That matters most for services: they run outside of the walls and do things for whoever asks, such as writing an app's settings, starting apps or erasing a disk. About ten are left, the ones that compilers, tests and browsers need. So behind the walls there is no simulator, clipboard, keychain, Shortcuts or graphics card, and no WebKit, whose parts the system would start outside. Whoever would ask the keychain which certificates are good gets the system's file of them (`SSL_CERT_FILE`); a company's own has to be named there by the person. macOS doesn't log a refused service: the one who asked does, as `failed to do a bootstrap look-up` of `com.apple.xpc`. Building with Xcode works, also for the simulator, and so do Chrome, Chromium and Firefox without a window.

Chrome needs the window server, and there macOS lets everything that a terminal has started see the screen, hear the keyboard and type, if the person has let the terminal. So whoever gets the window server starts without these rights (`give_up_rights`); how many windows are open and of which programs can still be seen. Without them macOS would also ask the person again before anybody gets into their Documents, Desktop or Downloads. No browser starts without that server, not even Playwright's, so a hub whose own home lies in one of these has checks without a browser.

A check sees its snapshot, and beside it only what the last check on trunk has left that passed in the same place: installs, build caches, downloads. It works in a copy that shares its contents with the original, and that copy is kept only when its snapshot becomes trunk (`checks/slots.rs`). What fails or never lands leaves nothing, or it would decide over everybody's next check. What has landed may leave something, too: a test that plants a file there would make all later ones pass, and an install that nobody asks for any more would hide that a fresh copy doesn't work. So once a day a check begins with nothing. If it fails, the second try has everything again, nobody is blamed, and finding out why becomes a task. Checks of the same snapshot that run one after the other share a copy.
Where the disk can't make such copies (ext4), the check gets the original itself, and if it fails or is stopped, nothing is left: the next one installs and builds everything anew.

The walls also mark whose a process is, so whatever is left when a check ends is found by that, and killed. The signal is for the process that was asked, and never for whoever got its number since: Linux has pidfds for that, macOS audit tokens. Only on a macOS so old that it takes no signal by audit token, a process that ends in the microseconds between the last look and the signal could be mistaken for the next one with its number.

Nobody behind the walls can listen on the hub's port, not even while no hub runs there: whoever asks the hub would send them a token. Checks can't connect to it either, because a browser sends the site's cookie to every port of this computer, and a check that got hold of it could read all projects. On Linux both hold from 6.7. Another account on the same computer could listen there while no hub runs, and would get that cookie.

What stays open: the rest of the network, so a check can send away the code it runs on. Whether a file exists, though not what is in it. On macOS also where: files have numbers, and the system gives the path of each, except in the folders for which it asks the person itself, such as Documents. Memory that others share by a number or a name: a test with PostgreSQL needs the same. On macOS, the arguments and variables of the person's other programs. On Linux before 6.12, signals to the person's other programs, and before Landlock's version 9 the sockets that are files, such as Docker's. On any Linux, the mode, owner and times of the person's files, which can be changed, though nothing read by that, and the names of what changes in a directory that somebody watches there (inotify).

So nothing secret stands in an environment or a command line. The password in the address of a mirror goes to Git's own store, a login code is typed in, and the hub drops all of its environment that it doesn't need when it begins. Whoever signs Git in with a variable such as `GH_TOKEN` has to do it in another way. One exception: a proxy whose address has a password in it, because every check needs that itself.

Of the processes that the person may still have, half stay theirs, whatever a check starts.

On Linux there are no terminals, because the person's lie where new ones would: `script`, `tmux` and tests with a pty fail there. `/dev/shm` is closed as well: Python's locks between processes don't work, and Chrome needs `--disable-dev-shm-usage`.

## HTTP

`hub/server/api.rs` has the routes. Commands are `POST /api/p/<owner>/<project>/<command>`, with `Authorization: Bearer <token>`; the hub stores only a hash of its hash, which itself is the cookie that lets a browser look. One's own project goes by its name alone. A person's token can let agents in; an agent's token can only be that agent, in that project.

**Who somebody is, whose a project is and who is in it** stands in `hub.db` and nowhere else (`people.rs`). A person is their username, for good. No agent gets the name of a person, and no person that of an agent, so `@name` means one of them.
Whoever wants something with a project finds it first (`People::find`), and what they find says what they may do (`Place::allow`): look, work, or decide who is in it. A private project can't be found from outside, and the answer is the one for a name that nobody has.
Every address of the API and the site is a line in `doors.rs`, which says who may come in, and both ask there before they do anything (`doors::enter`). An address without a line opens nothing, and a test tries each as everybody who could come. What a command needs is there too (`doors::need`): only the owner sets the rules or imports. What is for the owner isn't for their agents.
Whoever waits, or takes long to send something, is asked for again, and once more in the transaction that writes what a command did (`Ctx::once`). So somebody who is sent away is out with their agents at that moment, and what they have in line doesn't land.
An agent hears the same about every project but its own, whether there is one or not. On a hub for others a project that `hub.db` doesn't know stays shut, and what waits for an address from elsewhere, an import or a mirror, has four places of its own (`Server::far`), one per account.
Whoever had the computer first owns the hub on it. They need no account, and whatever is found there without a word about it is theirs.

When a hub has crashed, its port is free, and what is left of a check could take it and say that it is the hub. So a token goes only to the process that has `hub.pid` locked (`local::is_with_hub`), and a hub ends what the last one has left behind before it listens. A connection that ended with the last hub is given up at once: the next hub has the lock, but never hears of it. It listens at `127.0.0.1` and `[::1]` too, whatever `--host` says.
A hub is somebody's own or for others, and is told which when it starts; it never guesses from an address or a `Host`. One's own listens on that computer only, and answers without a token only if it was asked for by a name that nobody else can have, such as `localhost`. One for others (`knujia serve --public <origin> --front <file>`, `Server::publish`) has something in front that speaks HTTPS and sends the secret in that file as `knujia-front`. Pages, sign-in and everything else without a token come only that way; a program with a token may also come directly. It lets nobody in because of the computer that it runs on, has no `/api/here`, takes no keys of whoever started it along, imports from and mirrors to nothing but `https://` addresses that everybody can reach (`git/public.rs`), and runs no checks. Somebody without a token has seconds to say what they want. What needs its address asks `hub.origin()`, and so does everything that is only right on somebody's own computer.
A program speaks plain HTTP only to its own computer, where the hub or the end of a tunnel is, and HTTPS to every other one (`client/line.rs`). Folders, tokens and links know a hub elsewhere by one address for ever. Where it is at the moment, that address says (`GET /api`, `at`), and only that place gets the token, for what is about a project; signing in stays with the address itself. An answer without `x-knujia-version` is from something in between: the hub isn't there yet, and whoever asks goes on asking for most of a minute.
Bodies are packets (`core/wire.rs`): a JSON head and file contents behind it. Plain JSON is fine without contents.
`POST /api/here/<command>` is for programs on the same computer: the keeper does the round trip for a directory that it watches, so nobody has to look at all files. It opens a directory only for its own token, and the token may be from another hub. `no_keeper` means: do it yourself, and write the folder down.

## On disk

`KNUJIA_HOME` replaces `~/.knujia`.

```
~/.knujia/hub/projects/<name>.db     a project. <name>~<n> if somebody else had one of this name before
~/.knujia/hub/projects/<name>.index  which words are where, for show. Can be deleted at any time
~/.knujia/hub/hub.db                 people, their tokens, whose each project is and who is in it
~/.knujia/hub/git/<project>.git/     the project for Git
~/.knujia/hub/git/<project>.past/    what it came with: file contents that only its history has are read from there
~/.knujia/hub/slots/<project>/<n>/   where checks run, and beside it in <n>.kept/ what the last one on trunk has left there
~/.knujia/hub/backups/, damaged/     a copy of everything, a day old at most, and what restore replaced
~/.knujia/hub/hub.log, hub.pid       the hub is whoever has hub.pid locked
~/.knujia/credentials.json           a person's token for each hub
<project>/.knujia/config.json        which hub and which project
~/.knujia/mark.json                  what this computer marks each of them with. Without a mark, a cloned repository could say
                                     that it is somebody's folder of a project of theirs
~/.knujia/places/, unfinished/       which folders it looks after, and which are just becoming a project
<project>/.knujia/agents/<name>/     an agent's directory, with a .knujia/ of its own
```

## What was tried and taken out

- *Promises* (code that will exist) and *notes*: 24 agents used one note and not a single promise. An interface lands first instead, with a stub behind it (`land --more`).
- *Checks that run ahead*, on work that isn't handed in: they made everybody else's checks slower.
- *A line that remembers its merges*: 50 open submissions merge anew in about a second, and a memory can be wrong.
- *Fields that always say the same* (how long to wait, numbers for urgency, keys for tasks): 69 agents filled them in alike, or wrongly.

## Speed

On C101 with 100,000 files, 100,000 changes, and 200 agents (busy laptop, whole-process medians): `say` 8 ms, `show` 12–13, `save` 14–18, `land` (no checks) 45, hooks 6–21 (empty C binary 4, `git status` 1,509). Hub RSS ~60 MB ([bench/speed.md](../bench/speed.md)). Regressions need a reason.
