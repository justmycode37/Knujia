# The trial

Is Knujia really better than Git and GitHub for a team of agents? Three agents get a small product and eight tasks, once with Git and once with Knujia. The same model, the same words, the same person who changes their mind. This is built so that Knujia can lose, and sometimes it does.

    ./trial.py git                               scripted agents: what the tools themselves need
    ./trial.py knujia --model claude-haiku-5-5 --runs 3      real agents. They cost tokens
      --agents 6                                 so many of them
      --no-crash                                 nobody is killed
      --half                                     one goes on with what another left half done
    ./spend.py LOGS                              where the tokens went (LOGS: "log" of a run with --keep)

Everything happens in a temporary directory, with a hub of its own. Nothing goes to GitHub, and nothing of the person who runs it (their rules, tools, memory, accounts) reaches the agents.

## The other side

The best way we know to let agents work with Git: a clone for each, issues to take, pull requests, and a merge queue that tests every one of them together with the newest main. `bin/gh` stands in for GitHub, and is faster than the real one. `bin/news` waits until something concerns them, as Knujia does. The instructions are as long as Knujia's guide was then.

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

Nine hidden tests look at every new state of trunk, through the command line only. At the end somebody who wasn't there is asked three questions whose answers only the person's reasons have.

## What would be a loss

Written down before the first comparison. Knujia loses if, in the middle of all runs,

- fewer hidden tests pass, or the new one gets fewer reasons right, or
- it takes more than 10 % longer until everything is on trunk, or costs more than 10 % more tokens (weighted like their price), or
- in any run an edit is lost, or something breaks on trunk that worked, and the other side didn't have that.

It has won only if none of that is true and it needs at least 20 % less time or tokens. Anything else is a draw, and a draw is not enough to leave Git for.

## Results

31 December 2026, claude-haiku-5-5 unless a row says otherwise, on a laptop where fifteen other agents were working (load 20 to 185, so seconds are to be read with care). Both sides took turns. Each series was run once and is shown whole: nothing was added until it looked better.

In every run on both sides all hidden tests passed in the end. With several agents on C120 and C157 nothing that worked ever broke on trunk; for C69 see below. Three reasons of three were found each time, except for two runs with Knujia, marked *: there the new one gave a reason in other words than the trial listens for.

| | Git | Knujia | In the middle, Knujia needs | By the rule |
|---|---|---|---|---|
| **Three agents**, C157, tokens in thousands | 812 · 932 · 1,016 | 672 · 723* · 853 | 22 % less | **won**, just |
| seconds | 129 · 162 · 230 | 132 · 132 · 177 | 19 % less | |
| **Three agents**, C120, tokens | 1,001 · 1,035 · 1,370 | 895 · 1,313 · 1,207 | 17 % more | **lost** |
| seconds | 203 · 163 · 206 | 357 · 367 · 179 | 76 % more | |
| **Three agents**, C69, tokens | 1,004 · 1,174 · 1,873 | 602 · 980 · 1,147 | 17 % less | draw |
| seconds | 204 · 219 · 702 | 117 · 197 · 209 | 10 % less | |
| **One of three is killed**, C120, tokens | 1,019 · 1,163 · 1,396 | 868 · 969 · 1,006 | 17 % less | draw |
| seconds | 242 · 284 · 322 | 164 · 264 · 296 | 7 % less | |
| **Six agents**, C120, two runs, tokens | 1,309 · 2,004 | 836 · 1,205 | 38 % less | **won** |
| seconds | 132 · 524 | 107 · 242 | 47 % less | |
| **One agent alone**, C291 and C296, nine runs, tokens | 418 · 513 · 513 · 529 · 546 · 582 · 604 · 704 · 755 | 385 · 428 · 438 · 447 · 501 · 533 · 538 · 544 · 582 | 8 % less | draw |
| seconds | 188 · 222 · 224 · 235 · 238 · 241 · 272 · 282 · 971 | 165 · 183 · 187 · 193 · 199 · 218 · 220 · 222 · 236 | 16 % less | |
| **One agent alone**, C120, tokens | 594 · 664 · 830 | 734 · 739 · 751* | 11 % more | **lost** |
| seconds | 270 · 274 · 343 | 221 · 252 · 284 | 8 % less | |
| **One agent alone, claude-opus-5-6**, C333 and C337, six runs, tokens | 187 · 193 · 195 · 204 · 207 · 209 | 188 · 192 · 196 · 202 · 203 · 211 | the same | draw |
| seconds | 142 · 144 · 152 · 160 · 168 · 454 | 136 · 140 · 147 · 154 · 156 · 161 | 4 % less | |
| **One agent alone, claude-opus-5-6**, C320, two runs, tokens | 182 · 257 | 683 · 685 | three times as many | **lost** |
| seconds | 148 · 199 | 139 · 155 | 15 % less | |
| **What another left half done**, C157, tokens | 127 · 128 · 130 | 105 · 107 · 121 | 16 % less | draw |
| seconds | 80 · 84 · 150 | 63 · 73 · 78 | 13 % less | |
| **What another left half done**, C120, four runs, tokens | 107 · 116 · 146 · 160 | 74 · 93 · 104 · 112 | 25 % less | **lost** |
| seconds | 66 · 84 · 98 · 100 | 106 · 126 · 137 · 142 | 45 % more | |

| Sent back in all runs of a series | Git: conflicts, tests | Knujia: conflicts, tests |
|---|---:|---:|
| Three agents, C157 | 15, 6 | 1, 2 |
| Three agents, C120 | 19, 5 | 0, 8 |
| Three agents, C69 | 16, 7 | 0, 2 |
| Six agents, C120 (two runs) | 18, 12 | 0, 4 |

What a dead agent had begun and not handed in got to trunk with Knujia nearly always: 116 of 124 lines when one of three was killed, 115 of 115 and 92 of 92 when another went on. With Git it was 24 of 62, 19 of 114 and 30 of 161.

### How far to trust this

- Few runs, one small model, one small product. In the C157 series the difference in the middle (209,000 tokens) is hardly larger than what Git's own runs differ by (203,000).
- Only the two sides of one series can be compared: in C157 Git needed 10 % fewer tokens than in C120, although nothing had changed for it.
- Six agents and the crash were not measured again after C120.
- **C291 and C296**, one agent alone: both sides got shorter instructions than before, about 600 characters each, without rules for a team. The runs of each side differ by more than the two sides do. In seven of the nine pairs Knujia needed fewer tokens, in one as many, in one 29 % more. The four pairs with C291 were 8 % apart, the five with C296 17 %, and nothing that changed in between explains it. In its slowest run Git's agent waited for 658 seconds.
- **C320, C333 and C337**, a large model alone: both sides ran at the same moment. On C320 everything was on trunk after 139 and 155 seconds, but the agent went on for four minutes about a wish that was over, and one task stayed open. In one run Git's agent waited 313 seconds for news.
- **C157** was begun twice. The first time the trial called `knujia connect` in a way that no longer exists, after one run of Git was through (1,325,000 tokens, 192 s). That run isn't counted. In two of the three runs with work half done the trial had to call another agent: the first was told that nothing is left while the dead one still held the task.
- **C120**, half done: the results of Git's first run could not be saved, and it was run once more at the end.
- **C69**: the hidden tests gave up after 20 seconds, and in Git's third run one failed in three states and worked again one state later. That was most likely the load, so it doesn't count against Git, but its 702 seconds may be wrong, too. The limit is 300 seconds now.

With scripted agents, which need no time to think, the tools alone take 7 to 10 s with Knujia (49 to 52 calls) and 35 to 39 s with Git (255 to 271 calls).

One agent alone, C296, average of five runs in thousands of tokens: the work itself is the same with both, 341 with Git and 347 with Knujia. Versions and messages take 152 and 39. What a conversation carries from its first turn takes 53 and 58, because Knujia's tools make it 1,800 tokens longer. So even if Knujia said nothing at all, it could save hardly more than a third here.

### Shorter words, C186

Knujia on both sides. Only the guide and the descriptions of the tools differ: 9,400 characters, or 5,900 ([words](../words/README.md)).

| Three runs each | Long | Short |
|---|---|---|
| Tokens in thousands | 863 · 1,010 · 1,416 | 814 · 822 · 973 |
| Seconds | 113 · 137 · 652 | 107 · 114 · 139 |
| Called `start` although `land` had brought the next task | 7 of 15 | 0 of 15 |
| Told the others beforehand, with `save` | 41 times | 12 times |

**The short ones are not worse,** and that was the question. Three runs are too few to promise more. The 652 seconds are not the words' fault: one agent waited in a loop of its own, and one did its work twice.

### Where the tokens go

`spend.py` charges each text for its whole life in a conversation. Average of a run with three agents on C120, in thousands:

| | Git | Knujia |
|---|---:|---:|
| The work itself | 486 | 548 |
| Versions and messages | 316 | 119 |
| Settling conflicts, repairing what came back | 115 | 63 |
| Waiting | 20 | 2 |
| Finding out how it works, refused calls and the next try | not counted apart | 26 |
| What a conversation carries from its first turn | 156 | 197 |

What isn't work costs less than half with Knujia. The first two rows are best read together: agents with Git put edits, tests, commit and push into one command, and those with Knujia edit one place at a time, for a reason we don't know.

## What cost agents the most with Knujia

All of it is repaired, and what it cost was seen before that:

1. **Asking for a task by name that somebody has, or that is done.** `start T9` waited 50 seconds and then said so: 264 and 352 seconds in two runs of C120, which lost it that series. Now a name never waits.
2. **Calls of `start` with nothing new in them**: 58 of 68 landings were followed by one. Now `land` brings the next task along.
3. **A `land` that was refused although everything was there**, because small models write the reason inside of the summary. It is read as what it is now.
4. **Waiting 60 seconds for a dead agent.** It is 10 now.
5. **Being sent home in the seconds after a crash**, although the task of the dead one came back a moment later. Now they hear that nothing is ready yet.
6. **A wish that its own person had taken back came again and again**, and no agent was allowed to close it: 195 calls instead of 38 with the large model on C320. Now whoever names the newer words of that person closes it.
7. **Ten calls to take one change back**: a message ended the waiting for the checks, and the agent had to find out by itself what became of it, what its files are, and what is left of the task. Since C341 the news come with the outcome. That isn't measured yet.

## Where Git is better

- **One agent alone** has nobody in its way, and every model knows Git by heart. A small one was worse off with Knujia on C120, and since C291 a little better off, by less than what we call a win. For a large one it makes no difference: with Git it edits, tests, commits and pushes in one command, and `land` is a step of its own.
- **A small team where nobody dies** was worse off with Knujia on C120, and is better off only just on C157.

Knujia is better the more agents there are, and when one of them disappears.
