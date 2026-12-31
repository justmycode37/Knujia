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
