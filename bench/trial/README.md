# The trial

Is Knujia really better than Git and GitHub for a team of agents? Three agents get a small product and eight tasks, once with Git and once with Knujia. The same model, the same words, the same person who changes their mind. This is built so that Knujia can lose.

    ./trial.py git                               scripted agents: what the tools themselves need
    ./trial.py knujia
    ./trial.py git --model claude-haiku-5-5      real agents
    ./trial.py knujia --model claude-haiku-5-5 --runs 3
    ./trial.py git --model claude-haiku-5-5 --half      one goes on with what another left half done
    ./spend.py LOGS                              where the tokens went (LOGS: "log" of a run with --keep)

Everything happens in a temporary directory, with a hub of its own. Nothing goes to GitHub, and nothing of the person who runs it (their rules, tools, memory, accounts) reaches the agents. Real agents cost tokens.

## The other side

The best way we know to let agents work with Git: a clone for each (worktrees share branches and settings, and Git gives up when two agents write them at the same moment), issues to take, pull requests, and a merge queue that tests every one of them together with the newest main. `bin/gh` stands in for GitHub. It is faster than the real one: no network, no waiting for a runner. Every agent has an account of its own, which real teams of agents rarely have. And they get `bin/news`, which waits until something concerns them, as Knujia does: without it, one of them slept through ten minutes in the first try, while its task had been opened again. The agents get instructions of the same length as Knujia's guide.

## The tasks

The product keeps shared expenses, in 150 lines of Python. The tasks are small, but they have what makes teams hard:

| | |
|---|---|
| Two change the same function | the biggest debt first · leave out who is even |
| One needs what another is still writing | work out who pays whom · the command that prints it |
| One renames what the others use | `add` → `record`, `who` → `payer` · import, export, rounding |
| One was wrong, and has to go again | round to 10 cents, and when that is on trunk: take it back, keep the rest |
| The person changes their mind halfway | export as CSV, and when somebody is at it: no, as JSON |
| An agent dies with unsaved work | killed after a minute, as soon as it has edited something. Another one comes |

Nine hidden tests look at every new state of trunk, through the command line only. At the end somebody who wasn't there is asked three questions whose answers only the person's reasons have: why no 0.00, why no rounding, why JSON.

## What would be a loss

Written down before the first comparison. Knujia loses if, in the middle of all runs,

- fewer hidden tests pass, or the new one gets fewer reasons right, or
- it takes more than 10 % longer until everything is on trunk, or costs more than 10 % more tokens (weighted like their price), or
- in any run an edit is lost, or something breaks on trunk that worked, and the other side didn't have that.

It has won only if none of that is true and it needs at least 20 % less time or tokens. Anything else is a draw, and a draw is not enough to leave Git for.

## Results

31 December 2026, claude-haiku-5-5, on a laptop where fifteen other agents were working (load 30 to 185, so seconds are to be read with care). Both sides took turns. Each series was run once and is shown whole: nothing was added until it looked better.

### Three agents, nobody dies, C157

After the three things at the end of this page were repaired.

| Three runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Something broken on trunk in between | never | never |
| Tokens, weighted like their price | 812,000 · 932,000 · 1,016,000 | 672,000 · 723,000 · 853,000 |
| Tool calls | 100 · 121 · 127 | 111 · 115 · 135 |
| Until everything was on trunk | 129 · 162 · 230 s | 132 · 132 · 177 s |
| Sent back for conflicts | 4 · 5 · 6 | 0 · 1 · 0 |
| Sent back by tests | 1 · 3 · 2 | 0 · 0 · 2 |
| Reasons the new one found | 3 of 3, each time | 3 · 2 · 3 of 3 |

**In the middle Knujia needs 22 % fewer tokens and 19 % less time. By the rule above it wins,** but only just: the difference (209,000) is hardly larger than what Git's own runs differ by (203,000). Git needed 10 % fewer tokens in the middle than in the series before, although nothing had changed for it. So only the two sides of one series can be compared, never one series with another. The missing reason is one of words again: a 0.00 "looked like a debt to someone who was already even".

The series was begun twice. The first time the trial itself called `knujia connect` in a way that no longer exists, after one run of Git was through (1,325,000 tokens, 192 s, 9 of 9). That run isn't counted.

### What another left half done, C157

| Three runs each | Git | Knujia |
|---|---|---|
| Tokens, weighted like their price | 127,000 · 128,000 · 130,000 | 105,000 · 107,000 · 121,000 |
| Until it was on trunk | 80 · 84 · 150 s | 63 · 73 · 78 s |
| Lines of the dead one that got to trunk | 30 of 161 | 92 of 92 |

**17 % fewer tokens and 13 % less time: a draw.** And in two of Knujia's three runs the trial had to call another agent: the one who came was told "Nothing is left for you. Stop." while the dead one still held the task. See 4 below.

### Shorter words, C186

Knujia on both sides, built from the same source. Only the guide and the descriptions of the tools differ: 9,400 characters, or 5,900.

| Three runs each | Long | Short |
|---|---|---|
| Hidden tests, reasons, broken on trunk | all, all, never | all, all, never |
| Tokens, weighted like their price | 863,000 · 1,010,000 · 1,416,000 | 814,000 · 822,000 · 973,000 |
| Until everything was on trunk | 113 · 137 · 652 s | 107 · 114 · 139 s |
| Called `start` although `land` had brought the next task | 7 of 15 | 0 of 15 |
| Told the others beforehand, with `save` | 41 times | 12 times |

**The short ones are not worse,** and that was the question. In the middle they need 19 % fewer tokens and 17 % less time, but three runs are too few to promise that. The 652 seconds are not the words' fault: one agent waited ten minutes in a loop of its own for a file of another, and one did its work twice, because its files made way for a review and nobody said where they were. Now `start` says it.

### Three agents, nobody dies, C120

| Three runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Something broken on trunk in between | never | never |
| Tokens, weighted like their price | 1,001,000 · 1,035,000 · 1,370,000 | 895,000 · 1,313,000 · 1,207,000 |
| Tool calls | 131 · 139 · 166 | 151 · 188 · 170 |
| Until everything was on trunk | 203 · 163 · 206 s | 357 · 367 · 179 s |
| Sent back for conflicts | 5 · 8 · 6 | 0 · 0 · 0 |
| Sent back by tests | 0 · 1 · 4 | 1 · 4 · 3 |
| Reasons the new one found | 3 of 3, each time | 3 of 3, each time |

**By the rule above Knujia loses this series:** in the middle it needs 17 % more tokens and 76 % more time. On average the tokens are the same (1,135,000 and 1,138,000), and the runs differ more among themselves than the two sides do.

The time has a reason. In the first two runs one agent called `start` with "work through the open tasks until nothing is left", as our own guide told it to. That became a task of its own, so `start` had nothing else for it any more. It went through the others by number, and waited 50 seconds each time to hear that "T9" was done: 264 and 352 seconds. In the third run nobody did that.

### One of three is killed, C120

After a minute, as soon as it has edited something. Another one comes in its place.

| Three runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Something broken on trunk in between | never | never |
| Tokens, weighted like their price | 1,019,000 · 1,163,000 · 1,396,000 | 868,000 · 969,000 · 1,006,000 |
| Until everything was on trunk | 242 · 284 · 322 s | 164 · 264 · 296 s |
| Lines the dead one had not handed in that still got to trunk | 0 of 8 · 1 of 8 · 23 of 46 | 12 of 13 · 36 of 40 · 68 of 71 |
| What the one that came instead needed | 305,000 · 373,000 · 383,000 | 128,000 · 240,000 · 241,000 |
| Sent back for conflicts | 5 · 7 · 8 | 0 · 0 · 0 |
| Reasons the new one found | 3 of 3, each time | 3 of 3, each time |

**In the middle Knujia needs 17 % fewer tokens and 7 % less time.** By the rule above that is a draw, because it isn't 20 %. But every run of Knujia needed fewer tokens than any run of Git, and what the dead agent had begun was not begun again.

### What another left half done, C120

One task. Its agent is killed as soon as it has written 25 lines, and another one, who is told so, goes on.

| Four runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 2 of 2, each time | 2 of 2, each time |
| Tokens, weighted like their price | 107,000 · 116,000 · 146,000 · 160,000 | 74,000 · 93,000 · 104,000 · 112,000 |
| Until it was on trunk | 66 · 84 · 98 · 100 s | 106 · 126 · 137 · 142 s |
| Lines of the dead one that got to trunk | 19 of 114 | 115 of 115 |

Git's first run isn't among them: its results could not be saved, because older ones lay in their place, and it was run once more at the end.

**Knujia needs 25 % fewer tokens, and 45 % more time.** By the rule above the time makes it a loss. The agents worked for less long; but the hub waited 60 seconds before it gave the task of a dead agent to the one who asked for it.

### Six agents, C120

The same eight tasks, so that they stand in each other's way.

| Two runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Something broken on trunk in between | never | never |
| Tokens, weighted like their price | 1,309,000 · 2,004,000 | 836,000 · 1,205,000 |
| Until everything was on trunk | 132 · 524 s | 107 · 242 s |
| Sent back for conflicts | 9 · 9 | 0 · 0 |
| Sent back by tests | 5 · 7 | 2 · 2 |
| Reasons the new one found | 3 of 3, each time | 3 of 3, each time |

**Here Knujia wins: 38 % fewer tokens and 47 % less time,** though two runs are few. From three to six agents Git needs 46 % more tokens for the same work, and Knujia 10 % less.

### One agent alone, C120

All eight tasks, and nobody to stand in its way.

| Three runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Tokens, weighted like their price | 594,000 · 664,000 · 830,000 | 734,000 · 739,000 · 751,000 |
| Until everything was on trunk | 270 · 274 · 343 s | 221 · 252 · 284 s |
| Reasons the new one found | 3 of 3, each time | 3 · 3 · 2 of 3 |

**Knujia needs 11 % more tokens and 8 % less time, so by the rule above it loses.** The missing reason is one of words: the new one said that a 0.00 "looked like a debt, and one user thought they still had to pay", and the trial listens for the grandmother.

### Three agents, nobody dies, C69

| Three runs each | Git | Knujia |
|---|---|---|
| Hidden tests in the end | 9 of 9, each time | 9 of 9, each time |
| Tokens, weighted like their price | 1,004,000 · 1,174,000 · 1,873,000 | 602,000 · 980,000 · 1,147,000 |
| Tool calls | 119 · 153 · 200 | 104 · 147 · 176 |
| Until everything was on trunk | 204 · 219 · 702 s | 117 · 197 · 209 s |
| Sent back for conflicts | 2 · 7 · 7 | 0 · 0 · 0 |
| Sent back by tests | 1 · 2 · 4 | 0 · 1 · 1 |
| Reasons the new one found | 3 of 3, each time | 3 of 3, each time |

**In the middle Knujia needs 17 % fewer tokens and 10 % less time. By the rule above that is a draw.** Two of its three runs ended with a task that nobody could close: the undo of the rounding had opened it again.

Three things were wrong with the trial itself in this series. The tokens of an agent that something it had left running woke up again were only counted from there on: Git's third run was first reported here as 1,557,000. All numbers here are counted again from the logs. The hidden tests gave up after 20 seconds, and the third run of Git shows three states where one of them failed and worked again one state later. That was most likely the load, so it doesn't count against Git, but its 702 seconds may be wrong, too. The limit is 300 seconds now, and the repositories are kept.

With scripted agents, which need no time to think, the tools alone take 7 to 10 s with Knujia (49 to 52 calls) and 35 to 39 s with Git (255 to 271 calls). Both are complete.

### Where the tokens go

`spend.py` charges each text for its whole life in a conversation. Average of a run with three agents on C120, with and without a crash, in thousands:

| | Git | Knujia |
|---|---|---|
| The work itself | 486 | 548 |
| Versions and messages | 316 | 119 |
| Settling conflicts, repairing what came back | 115 | 63 |
| Waiting | 20 | 2 |
| Finding out how it works, refused calls and the next try | not counted apart | 26 |
| What a conversation carries from its first turn | 156 | 197 |

What isn't work costs less than half with Knujia. A part of that is given back: a conversation begins with 9,700 tokens instead of 7,300, mostly because of the tool definitions, and the work itself took more. 

On C157 we looked closer. Long paths are not the reason: they make up about 1.5 % of the tokens (estimated from their length), and 15 of 117 shell commands had a `cd` in them. Agents with Knujia changed files with 90 calls of their editor, in 57 steps, 39 of which held a single edit, and each step reads the whole conversation again: 23 % of all tokens. Those with Git made 12 such calls, and otherwise put edits, tests, commit and push into one shell command. So a part of their work is counted under versions here, and the first two rows are best read together. Why the same model edits differently is not known.

## What cost agents the most with Knujia, and what became of it

1. **Asking for a task by name that somebody has, or that is done.** `start T9` waited 50 seconds and then said so: 264 and 352 seconds in two runs. Agents did it because our own words had made them begin a task called "Go through the open tasks", 7 times in 4 of 6 runs. Now a name never waits (C152), and the words say that nothing is needed for the next open task (C139): 0 of 26 small agents began with such a title, 10 of 26 before.
2. **Calls of `start` with nothing new in them.** 58 of 68 landings were followed by one, 4.3 % of all tokens; now `land` brings the next task along. And 52 calls heard that nothing is ready, 4.2 %, most of them woken by news that didn't concern them.
3. **A `land` that was refused although everything was there.** 16 calls, 2.4 %: small models write the reason inside of the summary. It is read as what it is now (C131).

4. **Sent home too early.** Whoever asked for work in the seconds after a crash heard that nothing was left, and stopped, although the task of the dead one came back a moment later. Now they hear that nothing is ready yet. What remains are the few seconds, five at most when all is well, until the hub notices that a program has ended.

After a crash the hub also waited 60 seconds before others could go on. It is 10 now (C154).

With the first three repaired (C157) the calls of `start` cost 5.4 % of all tokens instead of 7.5 %, no `land` was refused, and nobody began a task called "Go through the open tasks". `land` brought the next task along 18 times; 8 of those agents called `start` all the same, as the guide still told them to, and got the same task again.

## Where Git is better today

- **One agent alone.** There is nobody to stand in its way, every model knows Git by heart, and its conversation begins 2,400 tokens lighter. Knujia needed 11 % more tokens for the same eight tasks.
- **A small team where nobody dies** was no better off with Knujia on C120, and is only just on C157.

Knujia is better the more agents there are, and when one of them disappears. One agent alone, six agents and the crash were not measured again after C120.
