# What is on disk

Where everything lies, how it is written, and how it comes back: `hub/{project,store,open,care,back,counts}.rs` and `client/receipts.rs`.

## Where

`KNUJIA_HOME` replaces `~/.knujia`.
Every experiment gets one of its own.

```
~/.knujia/hub/projects/<name>.db     a project. <name>~<n> if somebody else had one of this name before
~/.knujia/hub/projects/<name>.index  which words are where, for show. Can be deleted at any time
~/.knujia/hub/hub.db                 people, their tokens, whose each project is and who is in it
~/.knujia/hub/seal                   the key for receipts. Without it nobody can bring back what the hub has forgotten
~/.knujia/hub/git/<project>.git/     the project for Git, and <project>.past/ with what it came with
~/.knujia/hub/open/<project>/        what everybody may clone, and the answers to those who do
~/.knujia/hub/slots/<project>/<n>/   where this computer runs checks, also those of other hubs. What the last one on trunk has left is in <n>.kept/
~/.knujia/hub/backups/, damaged/     a copy of everything, a day old at most, and what restore replaced
~/.knujia/hub/hub.log, hub.pid       the hub is whoever has hub.pid locked
~/.knujia/landed/<hash>/             receipts of a project's newest changes, on every computer that works on it
~/.knujia/computer                   by this number every hub knows this computer
~/.knujia/credentials.json           a person's token for each hub
~/.knujia/keys.json                  what opens sealed files
~/.knujia/yes/<hash>                 for a hub and a project: what may run by itself on this computer
~/.knujia/places/, unfinished/       which folders the keeper looks after, and which are just becoming a project
~/.knujia/mark.json                  what this computer marks each of them with. Without a mark, a cloned repository could say
                                     that it is somebody's folder of a project of theirs
~/.knujia/programs/<kind>            knujia for other computers, such as linux-x86_64, on a hub for others
<project>/.knujia/config.json        which hub and which project
<project>/.knujia/agents/<name>/     an agent's directory, with a .knujia/ of its own
<directory>/.knujia/desk/            what the client knows of a directory: its index, and the lists private, sealed, waits and later
```

## Writing

- **One connection writes**, under a lock, in short transactions; many read at the same time.
  Merges, comparisons and checks happen outside the lock, and the write then makes sure that what they relied on is still true (`Project::change`).
- **The answer to a call is stored in the same transaction** as what the call did, so a call that is made again with the same id does nothing twice.
- **A changed table is a new step at the end of `STEPS`**, in `project.rs` for a project and in `people.rs` for `hub.db`.
  A step that is out never changes again.
- **A table that refers to objects** only has to store their hashes.
  Once a day what no row names is deleted, and nothing else has to know of the new table.
- **A command never waits.**
  If there is nothing yet, it returns the topics that could change that, and the server calls it again when one of them rings (`bell.rs`).
  That costs a connection and no thread.

- **Each look at a project keeps the cache that it began with**, and caches are limited by size and not by number (`core/kept.rs`).
  So what has begun before something was forgotten can't bring it back.

**When a hub ends**, whoever waits is sent away and asks the next one with the same id.

## Open and closed projects

A project that nobody has asked for in ten minutes is closed: its threads, files and memory go, and the next call opens it again (`open.rs`).
At most about 100 are open at once, and beyond that the ones that were quiet longest go first.

- **What no file knows** (who was here when, what fails, the bell) is its `Memory`, and stays.
  So whoever only listens holds a `Memory` and never an `Arc<Project>`, or the project stays open for ever.
- **A person's folder asks every few seconds.**
  As long as nothing was written, it gets the same answer without opening anything.
- **On one's own computer** a project with a copy elsewhere stays open, because what others push has to arrive by itself.
- **The daily work** of closed projects is done for one after the other, first those with the oldest copy, and passes over one whose history comes in.
- **If something in line waits for somebody who is here**, the project is opened once more when they count as gone (`look_again`).

## Once a day

A project is checked as a whole, copied, and cleaned of old answers, of checkpoints of more than two weeks, and of objects that nothing names (`care.rs`).
`knujia restore`, or a button on its page, puts the copy in the place of a damaged project, and the others go on.

## A hub that has gone back in time

Its computer may fail before the newest minute is kept elsewhere, or somebody puts an old copy in its place.
It gets back what had landed from the computers that have it (`hub/back.rs`, `client/receipts.rs`).

**A receipt** comes with the answer after each new change: what the tables say about it, its edits with their contents (up to 8 MB an answer), and a seal that only this hub can make.
Without the seal a member could bring in as landed what nobody has checked.
A computer keeps the newest 32 MB of them, and a new one gets those of the last hour.
All its directories take from there what landed while they were behind, so a change travels to each computer once (`back::along`).

1. Each command says the newest change that the computer has a receipt of, and each directory the one that it is `on`, by number and hash.
   The ten that it got last go along, because the newest may have lost its place, and then nothing else says what is new there.
   A hub that doesn't know it says `unknown_snapshot`, and the client brings what is missing first.
2. The hub answers each receipt: it has it, it needs these contents first, or the seal is wrong.
   Only the last one throws a receipt away.
3. If one stands on something that nobody here has, it waits (`behind`, 90 seconds) and holds up none of those after it.
   When the hub has one of those that wait, only that one waits no more.
4. If nothing else has landed, it is the same change again, with its number, submission and task.
   Otherwise its author hands it in again and it goes through `land` like any work, and whoever has it in their directory holds it as something taken along (`lost`), so it is neither reversed nor doubled there.
5. A directory whose snapshot nobody knows starts over: all its files are edits, of the change that it was on.
   What it can't offer (it waits for a yes, has no key here, can't be read) it names (`not_offered`), or the hub would take it for deleted.

**`hub.db` goes back too**, and whoever was sent away in the lost minutes is in again.
So the first receipt of something that the hub doesn't know, or a copy of `hub.db` in the place of a damaged one, shuts the project for all but its owner and their agents (`People::went_back`): others hear `unsure`.
The project's page asks the owner who may still be in and whether everybody may look.
A project that nobody else is in asks nothing.

**What no computer has is gone**: messages, tasks without a change, saves that are in no directory any more, accounts and invitations.
A change of more than 8 MB comes back if some directory still has its files.

## Numbers

What people see of lines and days is in `counts.rs`.

- **A line counts** if the files of a change have it more often than before, whatever its spaces, so moving and indenting count nothing.
- **Only as a file counts** what no person wrote or reads as text: pictures, lock files, what says it is generated, more than 256 KB, and every file of a change with more than 5,000.
- **A change belongs to the day** where its author was, which their computer says with every command, and to the person whose agent it was, never to an author whom only Git knows.
- **Each person's days** go to `hub.db`, once for the team and once with only what came after the project had become public, so a list of projects or somebody's year opens none of them.
  A profile opens at most eight.
