# Would you go back to Git?

Forty things that agents do with Git and GitHub in a week, each done both ways on a real project: Python-Markdown, 1,742 commits, 474 files. Several agents worked on it at once. Tokens are the characters of the commands and of what came back, divided by four. A script checked every answer from Knujia but the plain save: in the last run all are right.

**No, except for releases and whatever else is for the public.** For those there is the mirror on GitHub.

29 of the forty could be measured both ways: 42 calls and 6,751 tokens with Knujia, 64 calls and 9,567 with Git. That is 29 % less, and not the reason to switch. The reason is in the first three rows, and in what Git alone can't answer.

| | Knujia: calls, tokens | Git: calls, tokens | |
|---|---:|---:|---|
| **Two on the same function** | 1, 10 | 6, 710 | Git collides, Knujia has both |
| **Two new packages in a lock file** | 1, 10 | 6, 570 | Git collides, Knujia has both |
| **The same line, twice** | 2, 88 | 6, 724 | A collision for both. Knujia says who and why |
| **A file moves while another edits it** | 1, 41 | 4, 334 | Both get it right |
| Hand in, get the newest | 2, 21 | 2, 132 | Nothing to fetch, commit or push |
| Undo one landed thing, bring it back, mend it | 3, 30 | 7, 285 | |
| Put work aside, look at others' work, go on with it | 4, 284 | 9, 520 | Git needs it to be pushed first |
| Why is this line, this function here? | 2, 1,056 | 3, 2,024 | |
| Why was that decided? Who took it out? | 2, 327 | 2, 465 | |
| One change; what lies between two states | 2, 1,517 | 2, 1,638 | Knujia tells it function by function |
| What have I changed? | 2, 105 | 3, 173 | |
| One file back, all back, a part of somebody's work | 3, 69 | 3, 38 | The same. Knujia's can be undone |
| One directory, two landings | 4, 42 | 3, 110 | One call more |
| A file as it was | 1, 776 | 1, 489 | Knujia adds why it is so |
| Where is it used? | 1, 390 | 1, 156 | Knujia adds the code and the reasons |
| What landed lately? | 1, 1,132 | 1, 192 | **Git is shorter**: `log --oneline`. Knujia also says what changed |
| Run an old version | 2, 180 | 2, 37 | **Git is better**: a second directory next to yours |
| Which change broke it? | 8, 673 | 3, 970 | **Git is better**: `bisect run` does it alone. Knujia takes a call for each step, or the loop below |

## Where Git alone has no answer

These need GitHub, or a tool for it. Nothing could be posted there, so there is no number for GitHub, only for Knujia.

| | Knujia: calls, tokens |
|---|---:|
| Who is working on what? | 1, 129 |
| Why did the check fail? Hand it in again | 2, 186 |
| Open an issue | 1, 27 |
| Review something, answer the review | 4, 259 |
| A key in a file is stopped before it lands | 1, 89 |
| What is new since a release, for its notes | 1, 1,052 |

A binary file of 5 MB lands like any other, and without a network everything goes on: the hub is on your computer. With Git a commit works offline too, but nobody else gets it. The fortieth is a save: Knujia does it by itself.

Left out on purpose: tags and dates as names of versions, since `show "3.5"` finds the change of that release, and `say --to C12 "3.5"` gives any change a name; and copying somebody's file over yours, since it throws away what landed meanwhile.

## Which change broke it?

It worked in C5 and fails in C17. `test` stands for the command that tells:

```
lo=5 hi=17
while [ $((hi-lo)) -gt 1 ]; do
  m=$(((lo+hi)/2)); knujia undo . --at C$m >/dev/null
  if test; then lo=$m; else hi=$m; fi
done
knujia undo . --at trunk >/dev/null; knujia show C$hi
```

Whoever has edits of their own saves first, and ends with `undo . --at` that save instead of trunk. One call and about 80 tokens, tried on a small project with twelve changes. There is no command for it, because hardly anybody would use it: in a sample of about 29,600 shell calls that agents made in projects with Git, `git bisect` came up not once, `git tag` 4 times and `gh release` 12 times. `gh run`, which tells how the checks went, came up more often than all of them, and here that comes by itself.

## How far to trust this

One project and one run of a script that already knew the words, written by the agent that closed the gaps. It counts neither what an agent thinks nor the edits that settle a collision. Whether whole teams get further is measured in [trial](trial/README.md).
