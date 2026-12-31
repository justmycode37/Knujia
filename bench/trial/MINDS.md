# Does it help agents to hear what the others change?

Knujia tells an agent when somebody else is in the same function, when edits don't merge, and what became different on trunk. That costs tokens in every conversation. `minds.py` gives the same team the same tasks with different builds of Knujia, one with all of the news and others with some of it taken out.

    ./minds.py --model claude-haiku-5-5 --runs 4 --build no-news=/path/to/another/knujia

Three agents, eight tasks, and all of them in the same few functions of 150 lines of Python: one renames a field that another one's new code uses, one changes what a function returns while the next one builds on it. That is as close together as agents ever work, so if the news helps, it has to show here. Every state of trunk is tested, nine hidden tests in all.

## What came out

31 December 2026, claude-haiku-5-5, on a laptop with load 36 to 142, so the seconds say little. The first two columns took turns. The third ran an hour later, not in turns with them.

| Four runs each | All news | No news | Shorter news |
|---|---|---|---|
| Hidden tests in the end | 9 · 9 · 9 · 9 | 9 · 8 · 8 · 9 | 9 · 9 · 9 · 9 |
| Tokens in thousands, weighted like their price | 1,052 · 934 · 913 · 1,108 | 922 · 1,046 · 929 · 1,094 | 1,123 · 1,041 · 1,254 · 779 |
| … in the middle | 993 | 987 | 1,082 |
| Landings refused at once | 0 · 1 · 1 · 3 | 6 · 6 · 6 · 6 | 5 · 2 · 1 · 2 |
| Collisions settled, at `save` or `land` | 5 · 4 · 4 · 8 | 7 · 7 · 6 · 6 | 9 · 5 · 7 · 3 |
| Sent back by tests | 4 · 0 · 0 · 0 | 3 · 1 · 1 · 3 | 0 · 0 · 0 · 1 |
| Errors from code that isn't like that any more | 8 · 0 · 1 · 2 | 2 · 0 · 1 · 2 | 3 · 7 · 5 · 3 |
| Seconds until everything was on trunk | 129 · 128 · 139 · 172 | 127 · 160 · 169 · 235 | 174 · 157 · 167 · 146 |
| Tool calls | 172 · 145 · 132 · 172 | 117 · 133 · 126 · 147 | 149 · 154 · 169 · 105 |

Nothing broke on trunk in any of the twelve. claude-sonnet-5-6, one run each, shows no gain either: shorter news 9 of 9, 498,000 tokens, 2 refused, 138 s; no news 9 of 9, 414,000 tokens, 4 refused, 84 s.

**No clear gain.** The shorter news is no better than all of it either; what speaks for it is only that agents read less that they do nothing with.

- Tokens are the same. The news itself is about 2,500 tokens in a run; two runs of the same build differ by up to 475,000.
- Fewer landings are refused, but most of that is only moved: who hears of a collision settles it at `save` instead of at `land`. The collisions themselves are 21 with all news and 26 without.
- Two of the four runs without news ended with a hidden test missing, and none of those with news. That may be something, or luck: in earlier tries runs with all of the news missed the same test.

In two runs with all of the news we read what the agents did after each line. After "your edits and those of X don't merge" they do something. After "X is changing what you use, not landed yet" and "X has begun to use …" nobody did anything better than before.

## What we did with it

- Gone: what somebody is only just changing and you call, and that somebody has begun to call what you change.
- What is different on trunk is said before the next `save` only if your own new code calls it, or you edit it and it is gone or has another signature. Everything else can wait until it is in your directory.
- The shorter news wasn't shorter: 1,600 to 3,100 tokens in a run. Agents write a new note with every save, and each one went to everybody they had met. Now only the first note is a message of its own, a later one comes along with other news.

That last step hasn't had runs of its own. Counted in the messages of the four runs with the shorter news, it leaves out at most 18, 29, 20 and 18 % of their tokens; some of it is said later, with `save`.

## What this doesn't say

- Four runs find big differences only. We decided before the runs that anything smaller isn't worth its place.
- Everything is Python and small. Whether line numbers help for files without functions, or news across a big project, isn't answered.
- Not in the table: four runs that were cut off after 15 minutes at load 47 to 84, one with the shorter news that couldn't be scored because the script was out of date, and seven single tries with older builds or an older version of this script. None of them shows a clear gain.
