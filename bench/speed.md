# Speed

One project with **100,000 files, 100,000 changes, 10,000 tasks and 200 agents** (`bench/speed` builds it through the hub's own functions), the release binary, a real hub over HTTP. Measured are whole processes, from their start to their end, 200 runs each (`land` 50), on a laptop with a load of 38 to 65. So look at the middle, and at the least for what is possible.

| Milliseconds | Before: least / middle / 95 of 100 | Now | Goal |
|---|---|---|---:|
| hook before an edit | 9.6 / 28 / 204 | **5.5 / 7.8 / 9.8** | 3 |
| hook before a harmless command | 4.8 / 7.3 / 12 | 4.2 / 5.8 / 7.0 | 3 |
| hook after reading | 9.2 / 19 / 88 | 6.4 / 8.4 / 12 | 3 |
| hook after a command | 10 / 15 / 86 | 7.9 / 12 / 28 | 3 |
| hook at the end of a turn | 9.4 / 14 / 78 | 7.7 / 20 / 50 | 3 |
| hook at the beginning | 9.9 / 23 / 81 | 8.4 / 21 / 47 | 3 |
| `save`, nothing edited | 11 / 22 / 83 | 8.2 / 18 / 38 | 5 |
| `save`, one file edited | 13 / 26 / 104 | 9.9 / 14 / 26 | 5 |
| `show` a function | 12 / 20 / 81 | 9.8 / 13 / 25 | 5 |
| `show` without words | 13 / 29 / 145 | 8.1 / 12 / 20 | 5 |
| `say` | not built yet | 5.8 / 7.9 / 15 | 5 |
| `task` | 12 / 55 / 197 | 7.6 / 24 / 75 | 5 |
| `start`, work under way | 14 / 79 / 475 | 10 / 40 / 109 | 5 |
| `land` ten files, no checks | 37 / 226 / 751 | 22 / 45 / 65 | 10 |
| `start` in a new directory with 100,000 files, one run | 133,254 | 8,804 | 500 |

"Before" is C61. The load was higher in the last runs of `task` and `start`: one step earlier `start` took 9.1 / 14 / 29. The hub needs 57 to 62 MB, 76 while landing. The binary has 39 MB.

## Git, on the same files

| Milliseconds | Git: least / middle / 95 of 100 | Knujia, in the middle |
|---|---|---|
| `git status` | 512 / 1,509 / 2,661 | `save`: 18, 86 times faster |
| `git add` and `commit`, one file | 434 / 753 / 1,212 | `save`: 14, 54 times |
| `git merge`, ten files | 1,724 / 2,996 / 4,832 | `land`: 45, 67 times |

That is a very large project. In a small one Git is quick too, and nobody notices the difference.

## Why the goals weren't reached

- **3 and 5 ms.** An empty C program takes 3.3 ms at least here, and 4.3 in the middle: that is what macOS needs to start a process. A hook that asks the hub nothing takes 4.2, and the hub adds 1.3. Less is only possible without a process.
- **`land` in 10 ms.** It writes to the disk twice, for sure, at 4 to 8 ms each. One transaction instead of two would save one of them.
- **A new directory in 500 ms.** The system alone takes 4 seconds to clone 100,000 files. A spare directory made beforehand would do it, for 120 lines and as many files again.
- **A binary of 12 MB.** 31 of the 39 MB are the tables of the 18 grammars: Swift 7.6, C# 5.4, Kotlin 3.4, C++ 3.3.

## What helped

- The keeper watches the directory, so nobody looks at all files (80 to 200 ms became 25 to 38), and it opens the directory only when it needs it.
- One round trip less for each command: the version comes with every answer.
- Five indexes in the database, instead of reading whole tables.
- Not writing what hasn't changed: that an agent has seen something again, that there is no news.

Measured and left out: calls inside the process instead of over HTTP (0.13 ms), packed grammar tables (a binary of 14 MB, but tied to the inside of tree-sitter), and skipping files that are there already in a new directory (17 %).

## What `show` costs in the hub

The same project, without a process around it, the best of up to 40 runs, before and after T109 (load 12 to 21). Every changed file costs a landing about 2 µs for that, and the database is 1 % larger.

| `show` | Before | After |
|---|---:|---:|
| a function | 112 ms | 0.34 ms |
| a name that nothing has | 196 ms | 22 ms |
| a path that has moved or is gone | 7.1 ms | 0.09 ms |
| a commit's hash / one that isn't there | 15 / 171 ms | 0.14 / 9.9 ms |
| `src`, with all 100,000 files in it | 150 to 260 ms | 26 ms |
| without words, with 200 agents at work | 0.88 ms | 0.40 ms |

What is left for a name that nothing has: the last 1,000 changes are read, to say who took it out.
