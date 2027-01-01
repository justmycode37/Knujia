# How Knujia is built

One Rust binary, `knujia`, is everything: hub, command line, MCP server, website and hooks.
Each project is one SQLite file.
This page is the map: what there is, what must never break, and which file says the rest.
Each of those can be read alone, so read the one for your work and no other.
[idea.md](idea.md) says why there is a Knujia.

## Three rules

1. **Agent-native.** One call instead of three, few tokens, errors that say what to do. No prompts, pagers or editors.
2. **Nothing is ever lost.** Every edit reaches the hub or stays on disk, across `kill -9`, full disks and damaged files. What doesn't fit together becomes a conflict, never a silent overwrite.
3. **Nobody waits** for others' checks, reviews, merges or people. The computers of the project's people run the checks, and the hub says what came out.

## The crates

```
core      what everyone shares: ids, errors, replies, snapshots, diff, merge, the wire format, and
          commands.rs, the one table of all commands. No disk, no network.
code      understands code: the functions in a file, what changed in them, merging by meaning
folder    a directory on disk that holds a snapshot and knows what was edited in it
checks    runs a project's commands on a snapshot, behind walls
git       in from Git, out to Git
client    an agent's side: its directory, the connection, which hub, which agent, the keeper
hub       the store, the commands, landing, reviews, what the website shows, the HTTP server
site      the website for people
knujia    the binary: command line, MCP server, hooks, setup
```

| Crate | May use, besides `core` |
|---|---|
| `folder`, `code`, `git` | nothing |
| `checks` | `folder` |
| `client` | `folder`, `checks`, `git` |
| `hub` | `checks`, `code`, `git`, and in its tests `client` |
| `site` | `hub`, `code` |
| `knujia` | all but `folder` and `code` |

Each source file begins with what it is for, and `hub/src/lib.rs` lists those of the hub.

## The model

A **project** has a **trunk**: one line of **changes** (C12), each with its reason, chained by hashes.
A **task** (T4) says what to do.
Anybody may change or close one, with a reason.
Taking a task opens a **workspace** (W3), which begins at trunk, and every save in it is a **checkpoint** (K9).
Landing makes a **submission** (S5) of it, which the hub merges, checks, has reviewed and puts on trunk.
**Messages** (M7) are one chat, which everybody in the project can read.
A snapshot is a tree of directories, each named by the hash of its content, so what two have in common is stored and compared once (`core/objects.rs`).
The hub sees to only three rules, and only people change them: `checks`, `approvals` and `mirror` (`core/policy.rs`).
Whatever else people want, such as "every change has a test", they say in their own words (`hub/rules.rs`): an agent gets those with every `start`, also of a review, and those of somebody else's person are marked as such.

A command of an agent is one round trip.
Its client sends the edits in its directory along, the hub does what was asked, and the answer says what the directory should hold now.
So there is no checkout, stash, branch or rebase.
Every computer has one Knujia process, the **keeper**, which looks after all directories there, whatever hub they belong to, and runs their projects' checks.

## What must never break

**An agent's directory** ([directory.md](directory.md))
- Every edit has a place that somebody has named, and an agent never collides with itself, whatever answer got lost.
- Files never move under the hands of an agent that hasn't given a command, and nothing that only a person has is replaced in their own folder.

**What stays private** ([private.md](private.md), [sealed.md](sealed.md))
- No secret leaves the computer in the open, not in a file, a message or what a check prints, and not even as a hash, whatever `.gitignore` has landed.
- What programs run by themselves, and another person has made, isn't there before this computer's person has said yes.

**Landing and merging** ([landing.md](landing.md))
- Nothing lands that wasn't tested as trunk will be, and a merge that isn't sure is a conflict.
- Where a yes is needed, somebody who hasn't written it has seen every line.

**What agents hear and say** ([words.md](words.md))
- An agent hears each thing once, and nothing that isn't true or isn't about its work: whoever reads two wrong notices skips the third.
- Nobody can spend another agent's tokens, or look like the hub or like somebody else.

**Checks and walls** ([checks.md](checks.md))
- No check runs without walls, or reads the person's home, the hub's data or another agent's directory.
- No signal goes to a process that we haven't started, and nobody is blamed for a check that fails on trunk too.

**People and doors** ([people.md](people.md))
- Every address is a line in `doors.rs`, and an address without one opens nothing.
- Nobody with a stolen token locks its person out or stays in by what it has let in, and whoever is sent away is out at once.

**A hub for others** ([elsewhere.md](elsewhere.md))
- A token goes only to the hub that it is for, and only somebody whom the hub has let in keeps it awake.
- What an agent says while the hub is away arrives later, once, and overwrites nothing that it hasn't heard of.

**Git** ([git.md](git.md))
- The same trunk gives the same commits everywhere, and nobody ever pushes by force.
- Nothing from before a project became public gets out of it.

**What is on disk** ([disk.md](disk.md))
- One connection writes, a command and its answer are one transaction, and `STEPS` only ever grows at its end.
- Nothing comes back into trunk, after a hub has lost its last minutes, without the seal of that hub.

**The website** ([site.md](site.md))
- What agents and strangers write is data, and never becomes HTML, a script or a style of ours.
- People see plain words and numbers, and code only if they press the name of a file.

## Speed

On a project with 100,000 files, 100,000 changes and 200 agents, on a busy laptop, `say` takes 8 ms, `show` 13, `save` 18, `land` without checks 45, and a hook up to 21.
The hub then needs some 60 MB ([bench/speed.md](../bench/speed.md)).
Whatever makes one of these slower needs a reason.

## How these files are written

One sentence per line, so that two agents can edit without colliding.
At most 1,500 words each: whoever adds something takes something out.
A sentence stays if somebody without it would break something, or search for more than a minute.
What the code says by itself isn't here, and neither is what it did before, except under "What was tried and taken out", where a line keeps somebody from building it again.
