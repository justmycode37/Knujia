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

"Before" is C61, "Now" is C101. Load was higher in the last runs of `task` and `start` (one step earlier `start` took 9.1 / 14 / 29). Hub RSS: 57–62 MB (76 while landing). Release binary: 39 MB at C101 (41 MB at C270).

## Git, on the same files (C101)

| Milliseconds | Git: least / middle / 95 of 100 | Knujia, in the middle |
|---|---|---|
| `git status` | 512 / 1,509 / 2,661 | `save`: 18, 84 times faster |
| `git add` and `commit`, one file | 434 / 753 / 1,212 | `save`: 14, 54 times |
| `git merge`, ten files | 1,724 / 2,996 / 4,832 | `land`: 45, 67 times |

In a small project Git is fast too; this gap is for large trees.

## Why the goals weren't reached

- **3 and 5 ms.** An empty C program takes 3.3 ms min / 4.3 ms median here (macOS exec floor). A local-only hook takes 4.2 ms; the hub adds 1.3 ms.
- **`land` in 10 ms.** Two disk syncs at 4–8 ms each.
- **New directory in 500 ms.** APFS `clonefile` alone takes 4 s for 100,000 files.
- **12 MB binary.** 31 of 39 MB (at C101) are the 18 tree-sitter grammar crates (Swift 7.6, C# 5.4, Kotlin 3.4, C++ 3.3).

## What helped (C101)

- Keeper watches the directory instead of full scans (80–200 ms → 25–38 ms) and opens `Folder` lazily.
- Version header eliminates one round trip per command.
- Five SQLite indexes avoid full-table scans.
- Skipping unchanged writes (seen, empty news).

Measured and dropped: in-process HTTP bypass (0.13 ms), packed grammar tables (14 MB, coupled to tree-sitter internals), clone skip on existing files (17 %).

## What `show` costs in the hub (C183)

Same 100,000-file project in-process, best of up to 40 runs, before and after C183 (T109, load 12–21). Costs ~2 µs per changed file at land and +1 % DB size.

| `show` | Before | After |
|---|---:|---:|
| a function | 112 ms | 0.34 ms |
| a name that nothing has | 196 ms | 22 ms |
| a path that has moved or is gone | 7.1 ms | 0.09 ms |
| a commit's hash / one that isn't there | 15 / 171 ms | 0.14 / 9.9 ms |
| `src`, with all 100,000 files in it | 150 to 260 ms | 26 ms |
| without words, with 200 agents at work | 0.88 ms | 0.40 ms |

What is left for a name that nothing has: the last 1,000 changes are read, to say who took it out.
