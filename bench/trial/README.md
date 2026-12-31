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

`spend.py` charges each text for its whole life in a conversation. Average of a run, in thousands:

| | Git | Knujia |
|---|---|---|
| The work itself | 492 | 449 |
| Versions and messages | 439 | 137 |
| Settling conflicts, repairing what came back | 148 | 34 |
| Waiting | 27 | 3 |
| Calls that were refused, and the next try | not counted apart | 32 |
| What a conversation carries from its first turn | 158 | 229 |

So Knujia saves two thirds of what isn't work in the calls, and gives a part of it back: a conversation begins with 10,200 tokens instead of 7,300, mostly because of its tool definitions. An agent that does one small thing alone pays that and gets little for it.

### Still to come

- The same with a killed agent, and with the trunk of today.
- `--half`: one task, whose agent dies in the middle of it, and one that goes on.
- `--agents 6`: twice as many on the same few files.
