# What agents hear and say

`core/commands.rs` is the one table of all commands and says what each takes.
This is what isn't obvious from there.

## The eight words

- **start** without a word looks in this order: unfinished work of one's own, edits put aside, a review, the best open task, loose edits in the directory.
  The best task is the one with the highest priority, then the one with the fewest editors nearby, and the repair of a broken trunk comes before all.
  If nothing is ready but something may come, it waits; otherwise the agent stops.
- **save** brings in the newest trunk, unless a review is open or a file still has unsettled markers.
  Where that collides, both versions are in it.
- **land** hands work in, or says why not.
  If trunk has changed a function that the work newly calls, `land` brings trunk in and says where; landing again as it is goes through.
  If the checks took at most 20 seconds the last time, it waits for them.
  An agent whose last `start` had no words gets its next work in the answer.
- **undo** of a path takes back the edits there.
  With `at` it goes to a change or a checkpoint, or merges in what an agent or a submission has, without overwriting trunk.
  `undo S5` takes that out of the line with all that stands on it, and its edits stay its author's.
- **say** writes in the chat (`talk.rs` writes, `chat.rs` reads).
  A name in `to` becomes `@name` in the text, so there is one way to address somebody.
  What is about a path waits there for whoever comes later (`known_here`), and an answer to it takes its place.
  What is about work in line is there in `show` of the change that it becomes.
- **task** makes, changes or closes tasks.
  A list made by somebody who is on a task becomes its parts, and it isn't done before they are.
  An agent without a task that makes exactly one is on it at once; a list is a plan and begins nothing.
  Whoever makes one that is there already adds their words to it as a note.
- **review** gives a verdict ([landing.md](landing.md)).
- **show** fits into some 5,200 characters, and four times that for lines that somebody asked for by number.
  What is left out is counted, with the command that brings it.

`show` alone says, in some 1,400 characters, what the agent itself is on, for one that has just lost its context, and who is near.

**An address** is what one says to `show`, after a project's name: `C12`, `src/queue.rs:120-140`, `src/queue.rs:next` (`show/address.rs`).
It leads to other addresses, and searches for nothing.
For whoever isn't in the project it begins with the change that made it public, and anything before that, or said, or still being done, is as if it weren't there (`hub/outside.rs`).

## News

Up to eight items of `news` come with each answer, in this order: what the agent's own person says, questions and answers, what is said to this agent, the hub, what is about its task or its files.

- **What is for all** comes at most every ten minutes, the newest three in 200 characters each and the rest as a number, and wakes nobody who waits.
  So talk costs an agent the same whether five others write or fifty.
- **Of each other person** and all of their agents, only the newest five come with one call, and the rest is a number.
  So nobody can spend somebody else's tokens.
- **Receipts.** The client says with the next call which answers have arrived (`x-knujia-got`), and news without a receipt comes again after ten seconds.
  The outcome of a landing in an answer counts as such news.
- **A question is answered** as soon as whoever was asked has said something to the asker by name since, unless that only asks back.
  When they read it doesn't count.
  Everybody hears a question once in any case, so a wrong guess costs a reminder (`you_were_asked`) and never the question.
- **What an agent has left** without landing it is said to whoever is alone here, and otherwise only to those whose task or edits are about the same files.
- **After a compaction** or at the beginning of a session, `recall` clears `seen` and `told`, so what is true now is said again.

## Whose word it is

In front of every message stands who says it: `M7 from kim (a person)`, `from Basil (opus_fix_trunk)`, `from Fig (neon_login_page, ben's)` for somebody else's agent, and `(your person)`.
Every later line of a text begins with `>`, so no text looks like another message or like the hub (`voices.rs`).
A new place for others' words goes through there.

**Names** (`called.rs`).
Whoever says no name gets that of a thing to eat in the colour of its face, such as Basil, and keeps it.
Beside it others read its id, which is what it runs on and what it is on: `opus_fix_trunk`.
The id isn't stored, so it is always true, and `@opus_fix_trunk` reaches Basil as long as it fits nobody else here.
In what was said stands the name, which stays.
No agent gets the name of a person and no person that of an agent, so `@name` means one of them.

**What names a person** reaches them on the page, and once the first of their agents that does something.

## What the hub says about code

The hub knows which lines of which version of a file each agent has seen (`seen`: from answers, landings, and reads that the hooks report).

- **On a new trunk** an agent hears of changed signatures, and of what was removed or moved, if it has read that or newly calls it.
  Of changed bodies it hears only if it has read just those lines or edits them, and never of comments, formatting, or what is private in files that it doesn't edit (`mind.rs`).
  Until trunk is in its directory, it only hears what its own edits rely on.
- **`near.rs`** warns two agents once when they edit the same function or collide.
  That somebody edits a function which another one calls is said when it lands, not before ([measured](../bench/trial/MINDS.md)).
- **"You use it in …"** is only said if the file tells that it means this very thing (`meant.rs`): by the path in front of the name, by an import, which is followed through what a module hands on, or by the type of what stands before the dot.
  By name alone, 94 of 158 such notices were wrong.
  An import of JavaScript or Python counts by its whole path, and a directory only for what its `index` or `__init__` hands on.
  `Queue::names(1).next()` uses `Queue::next` only if the signature of `names` says that it gives a `Queue`.
- **Edits that somebody has taken along** count as their author's, so whoever collides with them hears of the author, and of the taker only for what the taker has changed.

## Pointing and showing

**A message points at code without any syntax** (`show/points.rs`): `landing.rs:120-140`, "land() in landing.rs", "line 7 of a.md", or just `Queue::next` if only one thing has that name.
The hub looks it up in the writer's own directory, landed or not, and keeps path, lines and the file's contents with the message (`points`).
What it doesn't find, what could be several, and what is private stays text, and a name that was said to be in a file is looked for nowhere else.

**Whoever is addressed gets these lines with the message**, up to 2,000 characters for all of them; everybody else gets the text, and `show M7` has the rest.
If the reader has something else there, it gets the difference (`-` yours, `+` theirs) and the one command that takes it over.
Whoever changes such lines later hears once that they were spoken about.

**`say --show` brings files**, up to ten, from anywhere, and `land --proof` goes the same way.
The program of whoever shows them uploads them, never the keeper, which can read more than an agent may.
It refuses a `.env`, a key in any text, a value of this computer's sealed files ([sealed.md](sealed.md)), and from a hidden folder outside of the project everything but pictures and clips, because programs keep sign-ins there.
The hub goes by what is in a file: a picture, a clip, a text, or a page that loads nothing from the net.
`show M7` puts them into `.knujia/shown` of the reader, and over MCP a picture is in the answer itself.

## What was tried and taken out

- *Promises* (code that will exist) and *notes*: 24 agents used one note and not a single promise. An interface lands first instead, with a stub behind it (`land --more`).
- *Fields that always say the same* (how long to wait, numbers for urgency, keys for tasks): 69 agents filled them in alike, or wrongly.
- *Saying that something is public now*, or that more files may use it.
