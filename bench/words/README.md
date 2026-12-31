# How short can Knujia's words get?

Every turn of every conversation carries Knujia's eight tool definitions and its guide. At C145 that was 9,408 characters. Now it is **5,927**, and small models call Knujia no worse than before.

## How it is measured

60 situations from real life ([`cases.json`](cases.json)): all eight tools with all 30 fields, and four in which nothing should be called. Every answer goes through Knujia's real parser. The models are claude-haiku-5-5 and gpt-6-luna, without tools of their own, in an empty directory. Gemini was not signed in, so it is missing. 1,496 calls in all, 240 of them thrown away because Codex still had a tool of its own.

```sh
cargo build -p knujia-core --example parse_call -p knujia --bin knujia
./bench/words/eval.py --label run --models haiku,gpt --tries 2 --workers 6
```

## What came out

| | Characters | Haiku right | GPT right | Haiku reads, tokens |
|---|---:|---:|---:|---:|
| C145 | 9,408 | 114 of 120 | 100 of 120 | 3,608 |
| first cut | 6,203 | 107 of 120 | 101 of 120 | 2,714 |
| nearly no words | 3,819 | 37 of 60 | 32 of 60 | 1,950 |
| last full run | 5,621 | 112 of 120 | 100 of 120 | 2,552 |
| **as merged**, only the 14 hardest cases | **5,927** | 14 of 14 | 10 of 14 | 2,651 |

Some calls ran out of time on a slow network and count as wrong here: 1 at C145, 5 in the first cut, 6 (Haiku) and 2 (GPT) in the last full run. The version that was merged had no full run of its own.

About 1,000 tokens less in every turn. Three tests keep it that way: `mcp.rs`, `commands.rs` and `guide.rs` fail if it grows.

**The goal was 3,000, and that can't be reached:** the structure of the eight tools, without a single word in it, has 3,076.

In [the trial](../trial/README.md) three agents with the short words needed 19 % fewer tokens in the middle, and everything was right. They told each other less beforehand (`save` 12 times instead of 41), so the guide now asks for it once more.

## What to know before changing a word

- **Eleven fields need no description**, their name says it: `summary` and `ruled_out` of `land`, `title`, `spec`, `first`, `needs` and `note` of `task`, `verdict` and `text` of `review`, `text` of `say`, `why` of `undo`.
- **`land.more` needs one.** Without it a Haiku set it on every finished landing.
- **An example is taken literally.** "Omit: glance." made both models send `what="glance"`, and "agent/S5" became `at="agent/opus-code"`.
- **Say what to do, not when not to.** "Only if a person asked" made GPT leave `people` out always; "For a person's request" didn't.
- **Without a word about it, `proof` becomes "All tests pass"** and `people` "Internal task".
- **`undo.about` has to say that it can also get a path from somebody else**, or nobody thinks of it (1 of 8 before).
- **`(everyone on it)` in `say.to`** keeps a message for a task from going to all.
- **Name the form of an id** (`M7`, `T4`), or small models invent one: `task: "current"`.
- **Absolute paths** that the guide asks for leak into Knujia's own arguments, unless it says "relative in Knujia tools".
- "Tell them whether it has landed" made Haiku send the person a message with an id in it. "Stop and reply in chat" works.
- Still wrong now and then: `show.what`, `at` and `path` mixed up, and `undo.why` filled in where nobody needs it.

# How short can Knujia's replies get?

The goal was to halve reply tokens while an agent works (`T127`), without hurting any task. **The honest cut is ~25–35% per call (50–65% on failures and collisions), and the floor is ~55–60% of the C197 baseline**, because most remaining tokens are diffs, code, specs and `why` that agents directly act on.

## Baseline audit (C197, 3-Haiku trial)

Measured with [`audit_replies.py`](audit_replies.py) over a full 3-Haiku `bench/trial` run (`59` Knujia calls, `49,239` chars ≈ `12,309` tokens, `~1,367` tok/landed task; `show` 43%, `land` 27%, `start` 21%, `save` 8%):

| Top 10 fields | Calls | Chars | Share | Acted on (next 2 calls) | What was cut |
|---|---:|---:|---:|---:|---|
| `file_diff` (`show --path .`) | 4 | 7,354 | 15.1% | 4/4 | Kept (line cap `300→220`) |
| `came back` + `output` | 4 | 8,491 | 17.4% | 4/5 | Drop `===`/`---` bars, `LINES 40→28`, hide `run`, shorter `next` |
| `edits` (`show`) | 7 | 4,505 | 9.2% | 2/7 | Cap `Kind::Value > 80`, `MOST 10→5`, test files `2` items / `60c` |
| `spec` | 19 | 4,264 | 8.7% | 10/19 | Kept (needed on first sight) |
| `collides` | 4 | 4,164 | 8.5% | 4/4 | Cap trunk-side summary `110c`, `why` `180c`, total `1400c` |
| `news` | 9 | 1,889 | 3.9% | 6/9 | Shorter prefixes, skip test-file churn for non-editors, cap landed approval text `120c` |
| `changes` | 3 | 1,573 | 3.2% | 3/3 | Summary cap `160→100c` |
| `changed` (review) | 2 | 1,281 | 2.6% | 2/2 | Shrinks via `show/edits` |
| `next` | 13 | 1,196 | 2.5% | 11/13 | Shorter hints in `landing`, `reviews`, `talk`, `mind`, `work` |
| `why` | 6 | 1,164 | 2.4% | 5/6 | Kept full in `show C#` (`800c`); `show <fn>` `500/200→260/120c` |

Also cut outside the top 10: `how it went` (4×, 966c, **0/4** acted on — passing `checks`/`proof`/`numbers` omitted and `reviews` compacted to 1 line), `wished for` (`600→200c`), `wish` (`"These are the person's own words."` → `"person's own words"`, 13×, **0/13** acted on), `free` hint in `work.rs`, and `show/search` excerpts (`SHOWN 12→8`).

## Results

### Paired reply eval ([`replies.json`](replies.json), [`eval_replies.py`](eval_replies.py))

20 real reply situations (old vs new, 2 tries each, tool calls checked by `parse_call`):

| | Reply chars | Haiku right | GPT right | Combined |
|---|---:|---:|---:|---:|
| Old (C197) | 6,920 | 39 of 40 | 40 of 40 | 79 of 80 (98.8%) |
| **New (C217)** | **5,231 (-24.4%)** | **40 of 40** | **39 of 40** | **79 of 80 (98.8%)** |

```sh
./bench/words/eval_replies.py --models haiku,gpt --tries 2 --workers 4
```

### End-to-end 3-Haiku trials (`bench/trial`, single run each)

| Build | Calls | Total chars | Avg/call | Excl. fail/coll per call | Passed / Why | Time | Cost |
|---|---:|---:|---:|---:|---|---:|---:|
| C197 baseline (3 fail, 4 coll) | 59 | 49,239 | 835 | 620 | 9/9, 3/3 | 182s | 965k |
| C212 Step 1 (4 fail, 1 coll) | 68 | 44,543 | 655 (-21.5%) | 600 (-3.2%) | 9/9, 3/3 | 143s | 953k |
| C217 Step 2 (0 fail, 0 coll) | 56 | 28,964 | 517 (-38.0%) | 517 (-16.6%) | 9/9, 3/3 | 123s | 653k |

Per-command averages from C197 → C217: `show` `1,320 → 828` (-37%), `start` `691 → 478` (-31%), `land` `962 → 589` (with 4 failures) / `400` (clean), `output`/failure `1,987 → 682` (-66%), `edits` `644 → 283` (-56%), `next` `92 → 54` (-41%), `how it went` vanished on landed changes.

## What did not work and where the floor is

- **50% across all replies is not reachable without losing code or reasons:** in C217, `code` + `outline` + `file_diff` + `spec` + `why` + `wished_for` + active `news` already make up ~68% of all reply characters. Cutting `file_diff` context or `why` hurts review quality and `knows_why`.
- **Removing `Traceback (most recent call last):`** caused GPT to guess the wrong file on an `AttributeError` test failure, so `telling()` only drops pure separator rules (`===`/`---`).
- **One cut left for later:** deduplicating `work_in` after the first `start` in an MCP session (`crates/knujia/src/mcp.rs`) saves ~3% (~1,000 chars/run), deferred to avoid colliding with `opus-talk`'s active `T124` refactor of `mcp.rs`.
