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

## What pages send over the wire (T293)

Measured on a copy of Knujia's own project (22+ agents, 1,300+ messages, 350 changes in 24 h). Before (C457): uncompressed full pages and full-part SSE reloads. After: lazy agent-to-agent folds (`/chat/M…-M…`), concise pace labels, `v=` skip on connect, and `zstd` compression (level 3 on pages; streaming `ZSTD_fast` with `window_log(18)` / `hash_log(14)` and flush per event on `/live`, sending whole changed parts).

| Over the wire | Before (C457) | After | Goal |
|---|---:|---:|---:|
| Open Projects `/` | 5.7 KB | **1.7 KB** | 15 KB |
| Open Today | 116.0 KB | **11.3 KB** | 15 KB |
| Open Chat | 268.7 KB | **5.0 KB** | 15 KB |
| Open Team | 20.1 KB | **4.1 KB** | 15 KB |
| Open About | 14.3 KB | **4.6 KB** | 15 KB |
| Open one change | 23.0 KB | **4.5 KB** | 15 KB |
| Open profile | 28.3 KB | **3.5 KB** | 15 KB |
| Live Chat (10 msgs, warm zstd stream) | 3,050.5 KB | **0.8 KB** (65–188 B/msg) | 1 KB/msg |
| Live Chat (connect with `v=` + 10 msgs) | 3,050.5 KB | **3.6 KB** (12 B + 3.0 KB + 9×68 B) | 1 KB/msg |
| Live Today (5 landings, warm zstd stream) | ~331 KB | **0.8 KB** (94–333 B/landing) | 1 KB |
| 100 simultaneous zstd `/live` readers RSS | — | **+79.8 MB idle / +115.8 MB active** (~1.16 MB/reader, down from ~3.5 MB) | — |

A browser without `zstd` (Safari before 26.3) gets the same pages unpacked (34 KB Chat, 18 KB/msg live).

## While nobody works (T273)

22 directories of 358 files, hub and keeper in one process, both builds side by side at a load of 83: **3,687 → 231 ms of processor a minute**, 0.4 % of a core. All of it is the keeper not looking where nothing happened (83 % of the gain) and not reading again which program an agent runs in (13 %). Measured and left out: the list of directories less often (3 %); the hub's sweep, weighing, search index, Git and numbers only after a write (all four together within the noise).
