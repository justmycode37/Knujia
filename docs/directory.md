# An agent's directory

How `client`, `folder`, `hub/desk.rs` and `hub/taken.rs` keep a directory right without a checkout, and lose no edit.
What is private or waits for a yes is in [private.md](private.md), and how agents go on while the hub is away in [elsewhere.md](elsewhere.md).

## One round trip

The hub knows which workspace an agent is on.
The directory only holds a snapshot, `tree`, and edits on top of it.
With every command that works on the directory (`Mark::Desk`) the client sends what it holds, and hears what it should hold:

```
Request  { args, model, knows, computer, desk: { workspace, tree, on, stamp, turn, edits, not_offered, read, stays } }  + contents
Response { reply, later, landed, forgotten, desk: { workspace, tree, on, files, left_out } }               + contents
```

1. **Edits first.** They go to the workspace that the directory was used for. If that has moved on without the directory, base `tree`, yours `tree + edits` and the workspace are merged.
2. **The command.**
3. **Where the directory should be now**: the agent's current workspace, or trunk. `files` has every path that differs from what the client has sent.

One command after a crash repairs everything.
If a file changed while the answer was on its way, nothing is written, and the client begins again with a new look.

**When an answer gets lost**, the directory still has edits that the hub already took in.
So the client puts a new random `stamp` on the directory with every answer that it has put in place, and counts `turn` up with every look that finds something new.
The hub compares a request with what came in last under that stamp, not with `tree`.
So an agent never collides with itself, and a request that a later one has overtaken is refused.

**A call with a directory never waits**, or the directory would stay locked.
If something may still come, the answer has `later`, and the client asks again without the directory, for up to 50 seconds.

Requests and answers carry contents up to 8 MB; the rest goes with `blobs` or comes with `fetch`.
What can't be stored (more than 64 MB, a path that some systems can't have) stays where it is, and the answer says so once (`not_saved`).
A directory with a valid `CACHEDIR.TAG` can be made again, so it doesn't travel, whatever `.gitignore` says.

## Where edits belong

Somebody has named the place of every edit.
Further edits go where the last ones went, also if that answer got lost.

| What happened | Where they go |
|---|---|
| The agent has no work | A **loose** workspace: no task, but saved, merged and shown like any other |
| It then starts a new task | They are the beginning of it |
| It takes up work with edits of its own | Along, if that comes to the same as staying. Otherwise they wait, and `start` offers them (`put_aside`) |
| It opens a review | They wait. A review gets nobody's other edits |
| Its work timed out, and nobody took it | The work is alive again, with them |
| Somebody else has taken it meanwhile | They stay in the old workspace, and both are told |
| It edits after handing in | They stay in that workspace, go along to its next work, or are loose once that has landed |
| Another directory has edits for loose ones that went into a task | Into that task (`went_to`), or the same lines would be there twice |
| An old directory brings edits for work that is over | A loose workspace of their own, and the agent is told |

What is in line keeps its own tree.
`storm.rs` in the hub's tests does all of this in any order and looks whether something is missing.

**Files never move under an agent's hands**: what the keeper saves by itself has `stays`, and the directory stays as it is until the agent gives a command.

## The keeper

Every computer has one Knujia process, the same program as the hub, and the first command starts it.
Commands go to it (`POST /api/here/…`), and it goes to the project's hub.
It knows what has changed, so a hook needn't look at every file, and while nobody works it leaves the directories alone (`Folder::take_news`).
Whoever closes a file is noticed at once, a file that a program keeps open within a minute, and a command always looks for itself.
Only the keeper takes the news away, so what a command has seen and couldn't send isn't forgotten.
It saves while agents think, lets the person's folder follow trunk, and runs checks.
Each hub has a thread of its own in it, or one that is away would hold up the others.

An agent gets its name and directory on its first look into the project (`hook.rs`), or with its first call where there are no hooks, and keeps them within a conversation.
A command that an agent gives for the person's folder runs at the same place in its own copy, or is refused.
What `sh -c`, `env -C`, a script, a variable or a here-document does isn't seen there.
When its program ends, its task goes back to the team ten seconds later, from its last edits; without that sign, after 30 silent minutes in which the hub was awake, so a closed lid takes nobody's work.

T3 Code starts programs without a terminal.
There Claude Code has our hooks and tools, Codex the tools, and Antigravity uses the commands.

So that the product starts there, a new directory gets a copy of what the person's folder ignores, and ten ports of its own if something listens (`client/ports.rs`).
Whoever gets another lock file hears what to run (`hub/running.rs`).

## The person's own folder

It follows trunk by itself, because a person gives no commands, and what they have edited stays on top.

- If that doesn't merge with trunk, the folder stays as it is, without markers, until an agent has settled it.
- If it doesn't merge with what the same person has edited in another folder, what doesn't fit becomes work of its own (`Plan::apart`), and both folders go on.
- If an answer got lost and their edits collide with what came into their work since, that work goes back to what their folder has, unless another folder has edited there (`desk::as_seen`).
- Nothing in it lands by itself, for it may be private.
  They say `land`, or an agent takes it with `undo . --at W…`.
- It is never refused, however a review in it has ended.

**Nothing that only the person has is replaced or brought back there.**
Only the folder that the project came from may say that something of its beginning is missing; in any other it just hasn't come yet (`desk::place`).
If something lands in the place of a file that was left out, theirs stays, and they hear once that the project has another version.
An agent's directory is ours: there such a file goes to `.knujia/desk/kept`.

## Taken along

What somebody takes along of another's edits is a fact: two snapshots, without these edits and with them (`taken.rs`).
It never changes, whatever is done with the edits afterwards.

- Which of them some work has is a part of its state, like its files, so going back, taking over and handing in need no rule of their own.
- Once it has landed, whatever became of it, it is over for everybody: whoever has the same edits starts from a snapshot that has them (`basis`, the only place that knows this).
- If only a part is taken back, two new ones take its place.
- As long as somebody has it, nobody else can take it, also under another name of the file.
