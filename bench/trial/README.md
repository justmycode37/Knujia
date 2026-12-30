# The trial

Is Knujia really better than Git and GitHub for a team of agents? Three agents get a small product and eight tasks, once with Git and once with Knujia. The same model, the same words, the same person who changes their mind. This is built so that Knujia can lose.

    ./trial.py git                               scripted agents: what the tools themselves need
    ./trial.py knujia
    ./trial.py git --model claude-haiku-5-5      real agents
    ./trial.py knujia --model claude-haiku-5-5 --runs 3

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

30 December 2026, claude-haiku-5-5, three agents, on a laptop where ten others were working.

| | Git, 3 runs |
|---|---|
| Hidden tests | 9 of 9, each time |
| Until everything was on trunk | 178 s (152 to 189) |
| Tokens, weighted like their price | 965,000 (887,000 to 978,000) |
| Tool calls, and those about versions | 129, 93 |
| Sent back by the merge queue | 4 to 6 times for conflicts, 0 to 2 times for tests |
| Reasons the new one found | 3 of 3, each time |

Knujia hasn't run yet. So this is what it has to beat, and it is a lot: these agents settle a conflict in a few calls, nothing broke on trunk, and their descriptions are so good that the reasons can be found later. What the killed agent hadn't committed was mostly written again: 41 of 41, 6 of 13 and 7 of 15 of its lines are on trunk.

These three runs still had worktrees. They will be repeated with clones, side by side with Knujia. With scripted agents, worktrees failed several times because of locks, and once a finished task was gone from main at the end; we don't know why. With clones, 16 of 16 scripted runs were complete.
